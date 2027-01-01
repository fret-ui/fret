use std::path::PathBuf;

use fret_a11y::accesskit;
use fret_core::{
    EditMode, EditPhase, InputEvent, KeyCode, NavDirection, NodeId, PseudoState, SeatId, UiAction,
    UiValue,
};
use fret_data::DataStore;
use fret_test::FretTester;

use super::{A11y, click, key, labelled, mount, point, pump, rows, store, triggers};
use crate::{craft_harness::record, package_fixtures::part, skins::common::node};

fn slide(id: u64, label: &str) -> UiValue {
    record([("id", id.into()), ("label", label.into())])
}

fn submenu_item(id: u64, label: &str, kind: u64, disabled: bool, items: UiValue) -> UiValue {
    record([
        ("id", id.into()),
        ("label", label.into()),
        ("shortcut", UiValue::Null),
        ("icon", UiValue::Null),
        ("variant", 0u64.into()),
        ("disabled", disabled.into()),
        ("checked", UiValue::Null),
        (
            "default_checked",
            (kind == 1)
                .then_some(false)
                .map_or(UiValue::Null, UiValue::from),
        ),
        ("group", UiValue::Null),
        ("kind", kind.into()),
        ("separator", false.into()),
        ("close_on_select", UiValue::Null),
        ("items", items),
    ])
}

const APP_IMPORTS: &str = r#"

import "@fret_ui/app/core"
import "@fret_ui/app/themes"
"#;

fn active_carousel_slide(ui: &FretTester) -> NodeId {
    let mount = ui.mounted().unwrap();
    mount
        .live_nodes()
        .find(|&node| {
            mount.part(node) == Some("slide")
                && ui.tree.state_attr(node, "data-active") == Some("true")
        })
        .unwrap_or_else(|| node(ui, "slide"))
}

#[test]
fn app_requests_remain_host_owned_and_carousel_is_bounded() {
    let official = r#"
FileDropzone(show_browse: true) {
    on browse => emit browse()
}
Stepper(steps: items, current: current, key: "stepper") {
    on request_step(id) => emit request_step(id)
}
Carousel(slides: slides, page <=> page)
"#;
    let minimal = r##"
frame &file_dropzone(
    key: "file_dropzone",
    drop_kinds: "external-files",
    role: .group,
    a11y_label: "Drop files here",
    h: 50px,
) {
    button &browse_files(key: "browse_files", a11y_label: "Browse files", w: 100px, h: 28px) {
        on click => emit browse()
    }
}
col &stepper(key: "stepper", role: .navigation, a11y_label: "Steps") {
    for step in (items) key (step.id) {
            button &step(
            a11y_label: step.label,
            h: 28px,
            align_y: .center,
            disabled: step.disabled == true,
            selected: step.id == current,
            aria_current: step.id == current ? .step : null,
            aria_describedby: &done,
        ) {
            on click => emit request_step(step.id)
            row(gap: 4px, align_y: .center) {
                text(step.label)
                if (step.completed == true) {
                    text &done("Completed")
                }
            }
        }
        }
}
col(role: .group, a11y_label: "Carousel") {
    for slide, index in (slides) key (slide.id) {
            if (index + 1 == page) {
                frame &slide(key: "slide", role: .group, a11y_label: slide.label) {
                text(slide.label)
            }
            }        }
    text &pagination_page(f"{page} / 3", key: "pagination_page", role: .status, aria_live: .polite)
    button &pagination_previous(a11y_label: "Previous slide", disabled: page == 1, w: 100px, h: 28px) {
        on click => {
                set page = page - 1
            }
    }
    button &pagination_next(a11y_label: "Next slide", disabled: page == 3, w: 100px, h: 28px) {
        on click => {
                set page = page + 1
            }
    }
}
"##;
    let minimal_imports = r#"
import { StepItem } from "@fret_ui/app/core"
import { CarouselSlide } from "@fret_ui/app/core"
"#;
    for (imports, body) in [(APP_IMPORTS, official), (minimal_imports, minimal)] {
        let steps = [
            (1u64, "First", false, true),
            (2u64, "Second", false, false),
            (3u64, "Blocked", true, false),
        ];
        let items = rows(steps.map(|(id, label, disabled, completed)| {
            record([
                ("id", id.into()),
                ("label", label.into()),
                ("disabled", disabled.into()),
                ("completed", completed.into()),
            ])
        }));
        let mut ui = mount(
            &format!(
                r#"
            {imports}
            extern current: RowKey
            extern readonly items: List<StepItem>
            extern readonly slides: List<CarouselSlide>
            "#
            ),
            body,
            store([
                ("items", items),
                (
                    "slides",
                    rows(steps.map(|(id, label, _, _)| {
                        record([("id", id.into()), ("label", label.into())])
                    })),
                ),
                ("current", 1u64.into()),
            ]),
            (440.0, 520.0),
        );
        let zone = if imports == APP_IMPORTS {
            part(&ui, "target")
        } else {
            node(&ui, "file_dropzone")
        };
        let browse = labelled(&ui, "Browse files");
        let step = labelled(&ui, "Second");
        let blocked = labelled(&ui, "Blocked");
        let next = labelled(&ui, "Next slide");
        let previous = labelled(&ui, "Previous slide");
        let mut a11y = A11y::new(&ui);
        let first_step = labelled(&ui, "First");
        assert_eq!(
            a11y.node(first_step).data().aria_current(),
            Some(accesskit::AriaCurrent::Step)
        );
        let done = ui
            .tree
            .semantic_node(first_step)
            .unwrap()
            .described_by
            .unwrap();
        assert_eq!(
            ui.tree.semantic_node(done).unwrap().label.as_deref(),
            Some("Completed")
        );
        assert_eq!(a11y.node(browse).role(), accesskit::Role::Button);
        assert!(a11y.node(blocked).is_disabled());
        assert!(a11y.node(previous).is_disabled());
        let paths = vec![PathBuf::from("image.png")];
        let location = point(&ui, zone);
        ui.dispatch(InputEvent::ExternalFileHover {
            paths: paths.clone(),
            point: location,
        });
        assert!(ui.tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
        ui.dispatch(InputEvent::ExternalFileDrop {
            paths: paths.clone(),
            point: location,
        });
        assert!(ui.take_output().into_actions().into_iter().any(|action| matches!(action,
            UiAction::ExternalFileDrop { target, paths: dropped, .. } if target == zone && dropped == paths
        )));
        click(&mut ui, browse);
        let output = triggers(&mut ui);
        let [(action, payload, seat)] = output.as_slice() else {
            panic!("expected one browse action, got {output:?}");
        };
        assert_eq!(action, "browse");
        assert_eq!(*payload, None);
        assert_eq!(*seat, SeatId::PRIMARY);
        click(&mut ui, blocked);
        assert!(triggers(&mut ui).is_empty());
        click(&mut ui, step);
        assert_eq!(
            triggers(&mut ui),
            [("step".into(), Some(2u64.into()), SeatId::PRIMARY)]
        );
        assert!(
            ui.tree
                .pseudo_state(first_step)
                .contains(PseudoState::SELECTED)
        );
        assert!(!ui.tree.pseudo_state(step).contains(PseudoState::SELECTED));
        let current = ui.store.path("current");
        assert!(ui.store.set(current, 2u64.into()));
        pump(&mut ui);
        assert!(ui.tree.pseudo_state(step).contains(PseudoState::SELECTED));
        assert!(
            !ui.tree
                .pseudo_state(first_step)
                .contains(PseudoState::SELECTED)
        );

        let mut slide = active_carousel_slide(&ui);
        for label in ["Second", "Blocked"] {
            click(&mut ui, next);
            assert!(!ui.tree.is_available(slide));
            slide = active_carousel_slide(&ui);
            assert_eq!(
                ui.tree.semantic_node(slide).unwrap().label.as_deref(),
                Some(label)
            );
        }
        click(&mut ui, next);
        assert_eq!(active_carousel_slide(&ui), slide);
        a11y.update(&ui);
        assert!(a11y.node(next).is_disabled());
        assert!(!a11y.node(previous).is_disabled());
        let status = if imports == APP_IMPORTS {
            part(&ui, "status")
        } else {
            node(&ui, "pagination_page")
        };
        assert_eq!(a11y.node(status).role(), accesskit::Role::Status);
        assert_eq!(
            a11y.node(status).data().live(),
            Some(accesskit::Live::Polite)
        );
        assert_eq!(
            ui.tree.text_content(status).map(|text| text.as_str()),
            Some("3 / 3")
        );
    }
}

#[test]
fn drag_only_dropzone_has_no_browse_button_and_still_accepts_files() {
    let mut ui = mount(
        APP_IMPORTS,
        r#"FileDropzone()"#,
        DataStore::new(),
        (360.0, 200.0),
    );
    let zone = node(&ui, "file_dropzone");
    assert!(ui.tree.find_by_key(zone, "browse_files").is_none());
    let paths = vec![PathBuf::from("image.png")];
    let point = point(&ui, zone);
    ui.dispatch(InputEvent::ExternalFileHover {
        paths: paths.clone(),
        point,
    });
    assert!(ui.tree.pseudo_state(zone).contains(PseudoState::DRAG_OVER));
    ui.dispatch(InputEvent::ExternalFileDrop {
        paths: paths.clone(),
        point,
    });
    assert!(ui.take_output().into_actions().into_iter().any(|action| matches!(action,
        UiAction::ExternalFileDrop { target, paths: dropped, .. } if target == zone && dropped == paths
    )));
}

#[test]
fn carousel_clamps_async_shrinks_without_rewriting_the_page() {
    let mut ui = mount(
        &format!("{APP_IMPORTS}\nextern readonly slides: List<CarouselSlide>"),
        r#"Carousel(slides: slides, page <=> carousel_page)"#,
        store([
            (
                "slides",
                rows([
                    slide(1, "East"),
                    slide(2, "South"),
                    slide(3, "West"),
                    slide(4, "North"),
                ]),
            ),
            ("carousel_page", 1.into()),
        ]),
        (360.0, 220.0),
    );
    let page = ui.store.path("carousel_page");
    let slides = ui.store.path("slides");
    let assert_page = |ui: &FretTester, label, status: &str| {
        assert_eq!(
            ui.tree
                .semantic_node(active_carousel_slide(ui))
                .unwrap()
                .label
                .as_deref(),
            Some(label)
        );
        assert_eq!(
            ui.tree
                .text_content(part(ui, "status"))
                .map(|text| text.as_str()),
            Some(status)
        );
    };
    assert_page(&ui, "East", "1 / 4");
    let east = ui.tree.occupant_id(active_carousel_slide(&ui)).unwrap();
    let all_slides: Vec<_> = ui
        .mounted()
        .unwrap()
        .live_nodes()
        .filter(|&node| ui.mounted().unwrap().part(node) == Some("slide"))
        .map(|node| (node, ui.tree.occupant_id(node).unwrap()))
        .collect();
    assert_eq!(all_slides.len(), 4);
    let next = labelled(&ui, "Next slide");
    click(&mut ui, next);
    let actions = ui.take_output().into_actions();
    let commits: Vec<_> = actions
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
    let [write] = commits.as_slice() else {
        panic!("expected one carousel commit action, got {actions:?}");
    };
    assert!(
        matches!(write, UiAction::SetPath { path, mode: EditMode::Absolute(value), .. } if *path == page && (value.as_i64() == Some(2) || value.as_f64() == Some(2.0)))
    );
    let revision = ui.store.revision(page).unwrap() + 1;
    assert!(ui.acknowledge_base_write(
        write,
        fret_base::WriteOutcome::Accepted {
            canonical: 2.into(),
            revision,
        }
    ));
    pump(&mut ui);
    assert_eq!(ui.store.get(page), Some(&UiValue::I64(1)));
    assert_page(&ui, "South", "2 / 4");
    for (slide, occupant) in all_slides {
        assert_eq!(ui.tree.occupant_id(slide), Some(occupant));
    }
    assert!(ui.store.set(page, 2.into()));
    pump(&mut ui);
    assert_page(&ui, "South", "2 / 4");
    assert!(ui.store.set(slides, rows([slide(1, "East")])));
    pump(&mut ui);
    assert_page(&ui, "East", "1 / 1");
    assert_eq!(ui.tree.occupant_id(active_carousel_slide(&ui)), Some(east));
    assert_eq!(ui.store.get(page), Some(&UiValue::I64(2)));
    assert!(A11y::new(&ui).node(next).is_disabled());
}

#[test]
fn two_submenu_levels_route_keyboard_and_restore_focus() {
    let imports = r#"@fret(1)

import "@fret_ui/app/core"

import { light } from "@fret_ui/app/themes"

extern readonly items: List<MenuItem>
"#;
    let official = r#"Menu(trigger_label: "Commands", items: items) {
    on select(id) => emit choose(id)
}"#;
    let minimal = r#"
menu() {
    button(a11y_label: "Commands", w: 94px, h: 32px) @wire(headless::Menu::Trigger) as part trigger
    col(w: 162px, a11y_label: "Commands") @wire(headless::Menu::Content) as part content {
        menu() @wire(headless::Menu::Entry) as part entry {
            frame(a11y_label: "More", w: 162px, h: 28px) @wire(headless::Menu::Trigger) as part trigger
            col(w: 155px, a11y_label: "More") @wire(headless::Menu::Content) as part content {
                menu() @wire(headless::Menu::Entry) as part entry {
                    frame(a11y_label: "Tools", w: 155px, h: 28px) @wire(headless::Menu::Trigger) as part trigger
                    col(w: 140px, a11y_label: "Tools") @wire(headless::Menu::Content) as part content {
                        menu_item(a11y_label: "Blocked", w: 140px, h: 28px, disabled: true) @wire(headless::Menu::Entry) as part entry
                        menu_item_checkbox(a11y_label: "Snap", w: 140px, h: 28px) @wire(headless::Menu::Entry) as part entry {
                            on click => emit choose(4u64)
                            frame(w: 12px, h: 12px) @wire(headless::MenuItemCheckbox::Indicator) as part indicator
                        }
                    }
                }
            }
        }
    }
}
"#;
    let branch = |id, label, items| submenu_item(id, label, 0, false, rows(items));
    let items = rows([branch(
        1,
        "More",
        vec![branch(
            2,
            "Tools",
            vec![
                submenu_item(3, "Blocked", 0, true, rows([])),
                submenu_item(4, "Snap", 1, false, rows([])),
            ],
        )],
    )]);
    for (imports, body) in [(imports, official), ("", minimal)] {
        let near_edge = format!(
            r#"
        col(w: 430px, pad_start: 235px) {{
            {body}
        }}
        "#
        );
        let mut ui = mount(
            imports,
            &near_edge,
            store([("items", items.clone())]),
            (450.0, 350.0),
        );
        let launcher = labelled(&ui, "Commands");
        assert!(ui.tree.set_focus_in(ui.root(), launcher));
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        let snap = labelled(&ui, "Snap");
        let blocked = labelled(&ui, "Blocked");
        let mut a11y = A11y::new(&ui);
        assert!(
            ui.tree
                .pseudo_state(blocked)
                .contains(PseudoState::DISABLED)
        );
        assert_eq!(a11y.node(snap).role(), accesskit::Role::MenuItemCheckBox);
        let nested: Vec<_> = ui
            .tree
            .layers()
            .paint_order()
            .filter(|layer| layer.parent_layer.is_some())
            .collect();
        assert_eq!(nested.len(), 2);
        let deepest_anchor = nested.last().unwrap().anchor.unwrap();
        let first_anchor = nested.first().unwrap().anchor.unwrap();
        assert!(
            nested.iter().any(|layer| {
                let anchor = layer.anchor.unwrap();
                let panel = ui.tree.visual_bounds(layer.root).unwrap();
                ui.tree.state_attr(layer.root, "data-side") == Some("left")
                    && panel.x < ui.tree.visual_bounds(anchor).unwrap().x
            }),
            "a submenu should flip at the right edge"
        );
        key(&mut ui, KeyCode::Arrow(NavDirection::Left));
        assert!(!ui.tree.is_available(snap));
        assert_eq!(ui.tree.focused(), Some(deepest_anchor));
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        if ui.tree.focused() == Some(blocked) {
            key(&mut ui, KeyCode::Enter);
            assert!(triggers(&mut ui).is_empty());
            key(&mut ui, KeyCode::Arrow(NavDirection::Down));
        }
        assert_eq!(ui.tree.focused(), Some(snap));
        let layer_count = |ui: &FretTester| ui.tree.layers().paint_order().count();
        assert_eq!(layer_count(&ui), 3);
        for (remaining, focus) in [(2, deepest_anchor), (1, first_anchor), (0, launcher)] {
            key(&mut ui, KeyCode::Escape);
            assert_eq!(layer_count(&ui), remaining);
            assert_eq!(ui.tree.focused(), Some(focus));
        }
        assert!(triggers(&mut ui).is_empty());
        key(&mut ui, KeyCode::Enter);
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        key(&mut ui, KeyCode::Arrow(NavDirection::Right));
        assert_eq!(layer_count(&ui), 3);
        if ui.tree.focused() == Some(blocked) {
            key(&mut ui, KeyCode::Arrow(NavDirection::Down));
        }
        assert_eq!(ui.tree.focused(), Some(snap));
        key(&mut ui, KeyCode::Space);
        let checkbox = ui.base.control(snap).unwrap();
        assert_eq!(
            ui.base.state(checkbox).unwrap().accepted_value(),
            &UiValue::Bool(true)
        );
        assert_eq!(
            triggers(&mut ui),
            [("choose".into(), Some(4_u64.into()), SeatId::PRIMARY)]
        );
        assert_eq!(layer_count(&ui), 3);
        key(&mut ui, KeyCode::Enter);
        assert_eq!(
            ui.base.state(checkbox).unwrap().accepted_value(),
            &UiValue::Bool(false)
        );
        assert_eq!(
            triggers(&mut ui),
            [("choose".into(), Some(4_u64.into()), SeatId::PRIMARY)]
        );
        assert_eq!(layer_count(&ui), 0);
        assert_eq!(ui.tree.focused(), Some(launcher));
        a11y.update(&ui);
        assert_eq!(a11y.node(launcher).label().as_deref(), Some("Commands"));
    }
}

#[test]
fn tall_submenu_scrolls_to_last_enabled_item_and_rejects_unsupported_branches() {
    let imports = r#"@fret(1)

import "@fret_ui/app/core"

import { light } from "@fret_ui/app/themes"

extern readonly items: List<MenuItem>
"#;
    let branch = |id, label, items| submenu_item(id, label, 0, false, rows(items));
    let mut leaves = vec![branch(
        4,
        "Unsupported branch",
        vec![submenu_item(5, "Hidden command", 0, false, rows([]))],
    )];
    leaves
        .extend((0..20).map(|index| {
            submenu_item(10 + index, &format!("Command {index}"), 0, false, rows([]))
        }));
    leaves.push(submenu_item(30, "Last command", 0, false, rows([])));
    let items = rows([branch(
        1,
        "More",
        vec![branch(
            2,
            "Tools",
            vec![branch(3, "Deep", vec![branch(6, "Formats", leaves)])],
        )],
    )]);
    let mut ui = mount(
        imports,
        r#"Menu(trigger_label: "Commands", items: items) {
    on select(id) => emit choose(id)
}"#,
        store([("items", items)]),
        (700.0, 210.0),
    );
    let launcher = labelled(&ui, "Commands");
    assert!(ui.tree.set_focus_in(ui.root(), launcher));
    key(&mut ui, KeyCode::Enter);
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    let formats = labelled(&ui, "Formats");
    assert_eq!(ui.tree.focused(), Some(formats));
    assert!(!A11y::new(&ui).node(formats).is_disabled());
    key(&mut ui, KeyCode::Arrow(NavDirection::Right));
    assert_eq!(ui.tree.layers().paint_order().count(), 5);
    let panel = ui.tree.layers().paint_order().last().unwrap().root;
    let viewport = ui
        .tree
        .children(panel)
        .iter()
        .copied()
        .find(|&child| ui.tree.scroll_viewport_rect(child).is_some())
        .expect("App submenu scroll viewport");
    let blocked = labelled(&ui, "Unsupported branch · Menu depth limit");
    assert!(A11y::new(&ui).node(blocked).is_disabled());
    click(&mut ui, blocked);
    assert!(triggers(&mut ui).is_empty());
    let last = labelled(&ui, "Last command");
    assert!(ui.tree.scroll_limit(viewport)[1] > 0.0);
    key(&mut ui, KeyCode::End);
    assert_eq!(ui.tree.focused(), Some(last));
    assert!(ui.tree.scroll_offset(viewport)[1] > 0.0);
    let [x, y] = point(&ui, last);
    assert!(ui.tree.visual_bounds(panel).unwrap().contains(x, y));
    key(&mut ui, KeyCode::Enter);
    assert_eq!(
        triggers(&mut ui),
        [("choose".into(), Some(30_u64.into()), SeatId::PRIMARY)]
    );
}
