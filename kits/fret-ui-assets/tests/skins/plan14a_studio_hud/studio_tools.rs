use fret_a11y::accesskit;
use fret_core::{
    InputEvent, PointerButton, PointerId, SeatId,
    input::{DropZone, PointerPhase},
    semantics::SemanticsRole,
};
use fret_data::{DataStore, blueprint::parse_blueprint_with_tags};
use fret_devtools::{DevTools, DevToolsAction, DevToolsSkin};
use fret_inspector::ModelInspectorParts;
use fret_test::Finder;

use super::{A11y, click, labelled, mount, point, pump, tags, triggers};
use crate::skins::common::{node, unique};

#[test]
fn outliner_skins_expose_the_same_visible_indent_guide_slots() {
    let studio = r#"@fret(1)

import "@fret_ui/studio" as studio

import "@fret_ui/studio" as workbench

import { studio_dark } from "@fret_ui/studio/themes"
"#;
    let minimal = r#"
tree_view &outline(key: "outline", row_template: "MinimalRow", row_capacity: 16, drag_kind: 7, a11y_label: "Outliner", row_height: 24.0 * $view.text_a11y_scale, indentation: 12, h: 150px) {
    scroll_view &rows(key: "rows", h: 100%, axis: .y) {
        host_slot &outline_content(key: "outline_content") @wire(headless::TreeView::Content) as part content
    }
}
"#;
    for (imports, body) in [
        (
            studio,
            r#"studio::TreeOutliner(view_height: 150px, row_capacity: 16, drag_kind: 7)"#,
        ),
        (
            studio,
            r#"workbench::WorkbenchOutliner(query <=> query, h: 150px)"#,
        ),
        (
            r#"@fret(1)

export component MinimalRow() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row(h: 24px) as part item {
        frame() @wire(headless::TreeView::Indent) as part indent {
            frame &indent_guides(key: "indent-guides", w: 100%, h: 100%) as part guides
        }
        frame(w: 16px, h: 24px) @wire(headless::TreeView::Trigger) as part trigger
        text(label)
    }
}
"#,
            minimal,
        ),
    ] {
        let mut ui = mount(imports, body, DataStore::new(), (360.0, 260.0));
        let outline = ui.base.control(node(&ui, "outline")).unwrap();
        ui.with_mount(|tree, store, base, _| {
            let mut root = fret_base::TreeRow::new("root", "Root");
            root.expanded = true;
            let child = |key: String, parent: &str| {
                let mut row = fret_base::TreeRow::new(key.clone(), key);
                row.parent = Some(parent.into());
                row
            };
            let mut tail = fret_base::TreeRow::new("tail", "Tail");
            tail.expanded = true;
            let mut entries = vec![root];
            entries.extend((0..32).map(|index| child(format!("row-{index}"), "root")));
            entries.extend([
                tail,
                child("first".into(), "tail"),
                child("last".into(), "tail"),
            ]);
            base.set_tree_view_rows(tree, store, outline, entries)
                .unwrap();
        })
        .unwrap();
        pump(&mut ui);
        let viewport = node(&ui, "rows");
        let view = ui.base.tree_view(outline).unwrap();
        assert!(view.row_node("last").is_none());
        let early: Vec<_> = (0..32)
            .filter_map(|index| view.row_node(&format!("row-{index}")))
            .collect();
        assert!(!early.is_empty());
        assert!(ui.tree.set_scroll_offset(viewport, [0.0, 10_000.0]));
        pump(&mut ui);
        let view = ui.base.tree_view(outline).unwrap();
        assert!(view.row_node("row-0").is_none());
        assert!(
            ["tail", "first", "last"]
                .into_iter()
                .filter_map(|key| view.row_node(key))
                .any(|node| early.contains(&node))
        );
        assert!(ui.tree.set_scroll_offset(viewport, [0.0; 2]));
        pump(&mut ui);
        let branch = ui
            .base
            .tree_view(outline)
            .unwrap()
            .row_node("root")
            .unwrap();
        let request = fret_core::semantics::SemanticActionRequest::new(
            &ui.tree,
            branch,
            fret_core::semantics::SemanticsActions::COLLAPSE,
            None,
        );
        let surface = ui.root();
        assert!(
            ui.base
                .dispatch_semantic(
                    &mut ui.tree,
                    &mut ui.store,
                    surface,
                    SeatId::PRIMARY,
                    request
                )
                .is_some()
        );
        pump(&mut ui);
        let view = ui.base.tree_view(outline).unwrap();
        assert!(view.row_info("row-0").is_none());
        for (key, end) in [("first", 1.0), ("last", 0.5)] {
            let row = view.row_node(key).unwrap();
            let guide = ui.tree.find_by_key(row, "indent-guides").unwrap();
            assert!(ui.tree.is_available(guide));
            assert!(ui.tree.is_painted(guide));
            let guides = view.indent_guides(key).unwrap();
            assert_eq!(guides.spans[0].span, 0.0..end);
            assert_eq!(guides.spans[0].ancestor.as_str(), "tail");
            let guide_bounds = ui.tree.visual_bounds(guide).unwrap();
            let row_bounds = ui.tree.visual_bounds(row).unwrap();
            if imports == studio {
                assert!(guide_bounds.width > 0.0);
                assert_eq!(guide_bounds.height, row_bounds.height);
                assert!(guide_bounds.x >= row_bounds.x);
                assert!(guide_bounds.x + guide_bounds.width <= row_bounds.x + row_bounds.width);
            }
            assert_eq!(A11y::new(&ui).node(row).role(), accesskit::Role::TreeItem);
        }
        if imports == studio {
            let source = view.row_node("root").unwrap();
            let target = view.row_node("first").unwrap();
            let id = PointerId::Mouse;
            ui.dispatch(InputEvent::PointerDown {
                id,
                button: PointerButton::Primary,
                point: point(&ui, source),
            });
            for (name, zone, fraction) in [
                ("before", DropZone::Before, 0.1),
                ("inside", DropZone::Inside, 0.5),
                ("after", DropZone::After, 0.9),
            ] {
                let bounds = ui.tree.visual_bounds(target).unwrap();
                ui.dispatch(InputEvent::PointerMove {
                    id,
                    point: [bounds.x + 120.0, bounds.y + bounds.height * fraction],
                    delta: [0.0, 20.0],
                });
                pump(&mut ui);
                assert_eq!(ui.tree.drag_over(), Some((target, zone)));
                assert_eq!(ui.tree.state_attr(target, "data-drop-zone"), Some(name));
                let style = ui.tree.style(target).unwrap();
                match zone {
                    DropZone::Before | DropZone::After => {
                        let offset = if zone == DropZone::Before { 1.0 } else { -1.0 };
                        assert!(
                            style
                                .decoration
                                .unwrap()
                                .shadows
                                .iter()
                                .any(|shadow| shadow.inset && shadow.offset == [0.0, offset])
                        );
                    }
                    DropZone::Inside => assert!(
                        style
                            .decoration
                            .unwrap()
                            .shadows
                            .iter()
                            .any(|shadow| shadow.inset && shadow.spread == 2.0)
                    ),
                }
            }
        }
    }
}

#[test]
fn devtools_skins_pick_from_the_surface_and_publish_accessibility() {
    let minimal = r#"@fret(1)

action fret_devtools_pick() = "fret.devtools.pick"

struct AccessibilityDetails {
    role: String
    label: String? = null
}

struct ElementDetails {
    accessibility: AccessibilityDetails? = null
}

struct Inactive {}

export component Panel() {
    state view: String = "elements"
    state elements: ElementDetails? = null
    state element_query: String = ""
    state style: Inactive? = null
    state store_model: Inactive? = null
    state store_query: String = ""
    state store_draft: String = ""
    state events: Inactive? = null
    state perf: Inactive? = null
    devtools_panel() {
        col {
            button &pick(key: "pick", a11y_label: "Pick an element", w: 140px, h: 24px) {
                on click => emit fret_devtools_pick()
            }
            col as part elements {
                scroll_view(axis: .y, w: 180px, h: 64px) {
                    host_slot(key: "element_rows", w: .fill, h: .fit) as part element_rows
                }
                text(elements?.accessibility?.role ?? "") as part accessibility_details
            }
            frame as part style
            frame as part store
            frame as part events
            col as part perf {
                frame as part perf_plot
            }
        }
    }
}

export component Row() {
    state label: String = ""
    state depth: Int = 0
    state branch: Bool = false
    state expanded: Bool = false
    state selected: Bool = false
    devtools_element(h: 20px) {
        text(label) as part item
    }
}
"#;
    {
        let program = parse_blueprint_with_tags(minimal, &tags(ModelInspectorParts::TAG_SPEC))
            .unwrap()
            .compile(&tags(ModelInspectorParts::TAG_SPEC))
            .unwrap();
        let analysis = program.analyze();
        assert!(analysis.errors.is_empty(), "{:?}", analysis.errors);
        assert!(analysis.warnings.is_empty(), "{:?}", analysis.warnings);
        let skin = DevToolsSkin::new(program, "Panel", "Row", 20.0, 8);
        let mut ui = mount(
            "",
            r#"
host_slot &tools_host(key: "tools_host", w: 380px, h: 385px)
"#,
            DataStore::new(),
            (560.0, 540.0),
        );
        let root = ui.root();
        let parent = node(&ui, "tools_host");
        let subject = node(&ui, "other");
        let mut tools = DevTools::default();
        tools
            .open(&mut ui.tree, &mut ui.store, root, parent, &skin)
            .unwrap();
        tools.sync(&mut ui.tree, &mut ui.store, &mut []).unwrap();
        pump(&mut ui);
        let button = ui.tree.find_by_key(tools.root().unwrap(), "pick").unwrap();
        click(&mut ui, button);
        let output = ui.take_output();
        assert!(output.actions.iter().any(|action| {
            tools
                .handle_action(&mut ui.tree, &mut ui.store, &mut [], action)
                .unwrap()
                == DevToolsAction::Handled
        }));
        assert!(tools.is_picking());
        let location = point(&ui, subject);
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            assert!(
                tools
                    .pick_input(
                        &mut ui.tree,
                        &mut ui.store,
                        &mut [],
                        root,
                        &phase.at(PointerId::Mouse, location)
                    )
                    .unwrap()
            );
        }
        assert_eq!(tools.selected(), Some(subject));
        assert!(!tools.is_picking());
        pump(&mut ui);
        tools.sync(&mut ui.tree, &mut ui.store, &mut []).unwrap();
        let elements = ui
            .store
            .public_value(tools.panel_state_path("elements").unwrap())
            .unwrap();
        let accessibility = elements.as_object().unwrap()["accessibility"]
            .as_object()
            .unwrap();
        assert_eq!(accessibility["role"].as_str(), Some("Button"));
        assert_eq!(accessibility["label"].as_str(), Some("Other player"));
    }
}

#[test]
fn devtools_commands_are_outside_the_five_tab_tablist() {
    let mut ui = mount(
        r#"
import { DevTools } from "@fret_ui/studio"
action pick() = "fret.devtools.pick"
"#,
        "DevTools() { on pick => emit pick() }",
        DataStore::new(),
        (560.0, 400.0),
    );
    let pick = labelled(&ui, "Pick an element");
    click(&mut ui, pick);
    assert_eq!(
        triggers(&mut ui),
        [("fret.devtools.pick".into(), None, SeatId::PRIMARY)]
    );
    let a11y = A11y::new(&ui);
    let tablist = unique(&ui, Finder::Role(SemanticsRole::Tabs));
    let tabs = node(&ui, "tabs");
    let strip = ui
        .base
        .state(ui.base.control(tabs).unwrap())
        .unwrap()
        .part(fret_base::PartId("strip"));
    assert_eq!(Some(tablist), strip, "tabs root: {tabs:?}");
    let tablist = a11y.node(tablist);
    assert_eq!(tablist.role(), accesskit::Role::TabList);
    assert_eq!(
        tablist
            .children()
            .map(|child| child.role())
            .collect::<Vec<_>>(),
        [accesskit::Role::Tab; 5]
    );
    for label in ["Pick an element", "Close DevTools"] {
        let command = a11y.node(labelled(&ui, label));
        assert_eq!(command.role(), accesskit::Role::Button);
        assert!(
            std::iter::successors(command.parent(), |parent| parent.parent())
                .all(|parent| parent.id() != tablist.id())
        );
    }
}
