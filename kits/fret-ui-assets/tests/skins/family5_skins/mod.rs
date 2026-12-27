mod activation;
mod tabs;

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
use fret_a11y::{
    Accessibility, ActionResult, GraftTarget,
    accesskit::{Action, ActionRequest, NodeId as AccessId, TreeId},
};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, NodeId, PointerId, SeatId, UiAction,
    input::PointerPhase, semantics::SemanticsRole, text::TextLayoutCache,
};
use fret_data::{
    DataStore, UiValue,
    patch::{CompiledModule, MountOptions},
};
use fret_test::{Finder, FretTester};

use crate::skins::common::{node, unique};

const OFFICIAL: &str = r##"@fret(1)

import { light } from "@fret_ui/app/themes"

import { Accordion, AccordionItem, Collapsible } from "@fret_ui/app/core"

import { Button } from "@fret_ui/app/core"

import { Checkbox } from "@fret_ui/app/core"

import { CheckboxGroup } from "@fret_ui/app/core"

import { CommandPalette } from "@fret_ui/app/core"

import { RadioGroup } from "@fret_ui/app/core"

import { Switch } from "@fret_ui/app/core"

import { ChoiceItem, Select } from "@fret_ui/app/core"

import { TabItem, Tabs } from "@fret_ui/app/core"

import { Toggle, ToggleGroup } from "@fret_ui/app/core"

import { Icons } from "@fret_ui/icons"

import "@fret_ui/studio" as dock

import "@fret_ui/studio" as icon

import "@fret_ui/studio" as inspector

import "@fret_ui/stories/app/_command_palette.fret" as gallery

extern accordion_rows: List<AccordionItem>

extern tab_rows: List<TabItem>

extern choices: List<ChoiceItem>

extern dock_rows: List<dock::DockTab>

extern enabled: Bool

extern palette_open: Bool = "test.palette_open"

action palette_dismiss() = "test.palette.dismiss"

export component PaletteGalleryTest() {
    gallery::GalleryCommandPalette(show_trigger: true)
}

export component WritablePalette(inout! visible: Bool) {
    CommandPalette(open <=> visible, show_close: true) {
        on dismiss => emit palette_dismiss()
    }
}

export component PaletteHostTest() {
    WritablePalette(visible <=> palette_open)
}

export component PaletteLocalTest() {
    state local_open: Bool = false
    WritablePalette(visible <=> local_open)
}

export component StudioTest() {
    col(w: 320px, gap: 8px) @theme(apply: studio_dark) {
        button &before(key: "before", a11y_label: "Before", h: 24px)
        dock::DockTabBar(tabs: dock_rows, active <=> tab_selection) {
            on close(request) => emit close(request)
        }
        button &after(key: "after", a11y_label: "After", h: 24px)
        toolbar() {
            frame(key: "icon_button_control") @wire(headless::Toolbar::Item) as part item {
                icon::IconButton(key: "icon_button", label: "Save", icon: $Icons.check) {
                    on activate => emit press_payload("studio")
                }
            }
        }
        inspector::InspectorSection(label: "Inspector") {
            override part trigger { pad_start: 9px }
            override part content { pad_top: 13px }
            text("Content")
        }
    }
}

import { studio_dark } from "@fret_ui/studio/themes"

export component ControlledTest() {
    col(w: 320px) {
        Accordion(items: accordion_rows, expanded: accordion_value, reveal_duration: 0) {
            on toggle(value) => emit select(value)
        }
        Button(label: "Save", disabled: blocked) {
            on activate => {
                if button_action != null {
                    emit press_payload("save")
                }
            }
        }
    }
}

export component AutomaticTest() {
    tabs &automatic(value: tab_selection) {
        on change(value) => emit select(value)
        row() @wire(headless::Tabs::Strip) as part strip {
            frame &tab_a(key: "tab_a", item_key: 1u64, w: 80px, h: 24px) @wire(headless::Tabs::Tab) as part tab {
                on click => emit close(1u64)
            }
            frame &tab_b(key: "tab_b", item_key: 2u64, w: 80px, h: 24px) @wire(headless::Tabs::Tab) as part tab
            frame &tab_c(key: "tab_c", item_key: 3u64, w: 80px, h: 24px) @wire(headless::Tabs::Tab) as part tab {
                on click => emit close(3u64)
                button &destination(key: "destination", a11y_label: "Destination", w: 80px, h: 24px)
            }
        }
    }
}

export component TabsTest() {
    col(w: 320px) {
        button &before(key: "before", a11y_label: "Before", h: 24px)
        Tabs(items: tab_rows, selected <=> tab_selection, activation: .Manual, orientation: .Vertical) {
            on close(item) => emit close(item)
            fill tabs {
                frame &tab_a(
                    key: "tab_a",
                    item_key: first_key,
                    a11y_label: "Alpha",
                    h: 28px,
                    w: 130px,
                    closable: true,
                ) @wire(headless::Tabs::Tab) as part tab
                if (middle) {
                    frame &tab_b(
                        key: "tab_b",
                        item_key: 2u64,
                        a11y_label: "Beta",
                        h: 28px,
                        w: 130px,
                        closable: true,
                        disabled: blocked,
                    ) @wire(headless::Tabs::Tab) as part tab
                }
                frame &tab_c(
                    key: "tab_c",
                    item_key: 3u64,
                    a11y_label: "Gamma",
                    h: 28px,
                    w: 130px,
                    closable: true,
                ) @wire(headless::Tabs::Tab) as part tab
            }
            fill panel(tab) {
                text(tab.content)
            }
        }
        button &after(key: "after", a11y_label: "After", h: 24px)
    }
}

export component DisclosureTest() {
    col(w: 320px) {
        Accordion(
            items: accordion_rows,
            expanded: expanded,
            multiple: multiple,
            collapsible: false,
            reveal_duration: 0,
            heading_level: 4,
        )
        Collapsible(open <=> disclosure_open, reveal_duration: 0) {
            text("More details")
        }
    }
}

export component ButtonsTest() {
    col(w: 320px, gap: 12px) {
        Button(label: "Save") {
            on activate => emit press_payload("save")
        }
        Button(label: "Commit", hold_ms: 100) {
            on activate => emit press_payload("commit")
        }
    }
}

export component ChoicesTest() {
    col(w: 320px, gap: 8px) {
        Toggle(key: "toggle_trigger", checked <=> pressed)
        ToggleGroup(key: "toggle_group", items: choices, selected <=> toggles, allow_empty: false)
        Checkbox(checked <=> checked)
        CheckboxGroup(items: choices, selected <=> checks, select_all_label: "Select all")
        Switch(checked <=> enabled)
        button &before(key: "before", a11y_label: "Before", h: 24px)
        RadioGroup(items: choices, selected: radio_selection, activation: .Manual)
    }
}
"##;

const INDEPENDENT: &str = r#"@fret(1)

struct SpecimenRow {
    id: RowKey
    label: String
    content: String = ""
    disabled: Bool
}

struct SpecimenChoice {
    id: RowKey
    label: String
    disabled: Bool
}

extern readonly rows: List<SpecimenRow>

extern readonly choices: List<SpecimenChoice>

extern enabled: Bool

export component TabsTest() {
    col(w: 320px) {
        button &before(key: "before", a11y_label: "Before", h: 24px)
        tabs &tabs(key: "tabs", value <=> tab_selection, activation: .manual, orientation: .vertical) {
            on close(key: key) => emit close(key)
            col &tabs_list(key: "tabs_list") @wire(headless::Tabs::Strip) as part strip {
                text &tab_a("Alpha", key: "tab_a", item_key: first_key, h: 28px, w: 130px, closable: true, hit: .opaque) @wire(headless::Tabs::Tab) as part tab
                if (middle) {
                    text &tab_b(
                        "Beta",
                        key: "tab_b",
                        item_key: 2u64,
                        h: 28px,
                        w: 130px,
                        closable: true,
                        disabled: blocked,
                        hit: .opaque,
                    ) @wire(headless::Tabs::Tab) as part tab
                }
                text &tab_c("Gamma", key: "tab_c", item_key: 3u64, h: 28px, w: 130px, closable: true, hit: .opaque) @wire(headless::Tabs::Tab) as part tab
            }
            text &panel_a("Alpha content", item_key: 1u64, h: 24px) @wire(headless::Tabs::Panel) as part panel
            text &panel_b("Beta content", item_key: 2u64, h: 24px) @wire(headless::Tabs::Panel) as part panel
            text &panel_c("Gamma content", item_key: 3u64, h: 24px) @wire(headless::Tabs::Panel) as part panel
        }
        button &after(key: "after", a11y_label: "After", h: 24px)
    }
}

export component DisclosureTest() {
    col(w: 320px) {
        accordion &accordion_sections(
            key: "accordion_sections",
            value: expanded,
            multiple: multiple,
            collapsible: false,
            reveal_duration: 0,
            heading_level: 4,
        ) {
            col() {
                for row in (rows) key (row.id) {
                    col() {
                        frame() @wire(headless::Accordion::Heading) as part heading {
                            text &accordion_toggle(row.label, item_key: row.id, h: 32px) @wire(headless::Accordion::Trigger) as part trigger
                        }
                        frame &accordion_mark(key: "accordion_mark", w: 14px, h: 14px, hit: .none) @visual_from(&accordion_toggle, .open) {
                            when .open { rotate: 180deg }
                        }
                        text &accordion_body(row.content, item_key: row.id, h: 22px) @wire(headless::Accordion::Content) as part content
                    }
                }
            }
        }
        collapsible(open <=> disclosure_open, reveal_duration: 0) {
            text &collapsible_toggle("Details", key: "collapsible_toggle", w: 180px, h: 28px) @wire(headless::Collapsible::Trigger) as part trigger
            text &collapsible_body("More details", key: "collapsible_body", w: 180px, h: 24px) @wire(headless::Collapsible::Content) as part content
        }
    }
}

export component ButtonsTest() {
    row(w: 320px, gap: 12px) {
        base_button() {
            text &button("Save", key: "button", w: 96px, h: 36px) @wire(headless::Button::Trigger) as part trigger {
                on press => emit press_payload("save")
            }
        }
        hold_button(hold_ms: 100) {
            frame &hold_button(key: "hold_button", h: 42px, w: 110px, a11y_label: "Commit") @wire(headless::HoldButton::Trigger) as part trigger {
                on press => emit press_payload("commit")
                frame(align_y: .center) {
                    text &caption("Commit", key: "caption", w: 60px, h: 28px)
                }
            }
        }
    }
}

export component ChoicesTest() {
    col(w: 320px, gap: 8px) {
        toggle(value <=> pressed) {
            text &toggle_trigger("Toggle", key: "toggle_trigger", h: 26px) @wire(headless::Toggle::Trigger) as part trigger
        }
        toggle_group &toggle_group(key: "toggle_group", value <=> toggles, allow_empty: false) {
            for row in (choices) key (row.id) {
                text &toggle_item(row.label, item_key: row.id, disabled: row.disabled, w: 85px, h: 26px) @wire(headless::ToggleGroup::Item) as part item
            }
        }
        checkbox(value <=> checked) {
            frame &checkbox(key: "checkbox", a11y_label: "Show grid", h: 28px) @wire(headless::Checkbox::Trigger) as part trigger {
                frame &checkbox_glyph(key: "checkbox_glyph", w: 16px, h: 16px, hit: .none) @wire(headless::Checkbox::Glyph) as part glyph
            }
        }
        checkbox_group &checkbox_group(key: "checkbox_group", value <=> checks) {
            text &checkbox_group_all("Select all", key: "checkbox_group_all", h: 26px) @wire(headless::CheckboxGroup::Trigger) as part trigger
            for row in (choices) key (row.id) {
                text &checkbox_group_item(row.label, item_key: row.id, disabled: row.disabled, h: 26px) @wire(headless::CheckboxGroup::Item) as part item
            }
        }
        switch(value <=> enabled) {
            frame &switch(key: "switch", a11y_label: "Auto-save", h: 28px) @wire(headless::Switch::Trigger) as part trigger {
                frame &switch_thumb(key: "switch_thumb", w: 14px, h: 14px, hit: .none) @wire(headless::Switch::Thumb) as part thumb
            }
        }
        button &before(key: "before", a11y_label: "Before", h: 24px)
        radio_group &radio_options(
            key: "radio_options",
            value: radio_selection,
            orientation: .vertical,
            activation: .manual,
        ) {
            for row in (choices) key (row.id) {
                frame &radio_option(item_key: row.id, disabled: row.disabled, a11y_label: row.label, h: 26px) @wire(headless::RadioGroup::Item) as part item {
                    frame &radio_dot(key: "radio_dot", w: 12px, h: 12px, hit: .none) @wire(headless::RadioGroup::Dot) as part dot
                }
            }
        }
    }
}
"#;

const CONTRACT: &str = r#"
extern readonly accordion_value: RowKey?
extern readonly expanded: List<RowKey>? = "expanded"
extern multiple: Bool = "multiple"
extern tab_selection: RowKey? = "tab_selection"
extern first_key: RowKey = "first_key"
extern middle: Bool = "middle"
extern blocked: Bool = "blocked"
extern radio_selection: RowKey? = "radio_selection"
state disclosure_open: Bool = false
state pressed: Bool = false
state toggles: RowKey = 1u64
state checked: Bool? = null
state checks: List<RowKey> = [1u64]
extern readonly button_action: String?
action press_payload(String) = "press"
action close(RowKey) = "close"
action select(RowKey?) = "select"
"#;

fn mount(source: &str, template: &str) -> FretTester {
    static OFFICIAL_MODULE: OnceLock<Arc<CompiledModule>> = OnceLock::new();
    static INDEPENDENT_MODULE: OnceLock<Arc<CompiledModule>> = OnceLock::new();
    let compile = || {
        crate::package_fixtures::compile(&format!("{source}\n{CONTRACT}"), fret_base::CONTROL_TAGS)
    };
    let module = match source {
        OFFICIAL => Arc::clone(OFFICIAL_MODULE.get_or_init(compile)),
        INDEPENDENT => Arc::clone(INDEPENDENT_MODULE.get_or_init(compile)),
        _ => compile(),
    };
    let mut store = DataStore::new();
    let rows = |tabs| {
        [(1_u64, "Alpha"), (2, "Beta"), (3, "Gamma")].map(|(key, label)| {
            let mut fields = std::collections::BTreeMap::from([
                ("id".into(), key.into()),
                ("label".into(), label.into()),
                ("content".into(), label.into()),
                ("disabled".into(), false.into()),
            ]);
            if tabs {
                fields.insert("closable".into(), true.into());
                fields.insert("dirty".into(), false.into());
            }
            UiValue::Object(Arc::new(fields))
        })
    };
    let choices = [
        (1_u64, "Alpha", false),
        (2, "Beta", true),
        (3, "Gamma", false),
    ]
    .map(|(key, label, disabled)| {
        UiValue::Object(Arc::new(
            [
                ("id".into(), key.into()),
                ("label".into(), label.into()),
                ("disabled".into(), disabled.into()),
            ]
            .into(),
        ))
    });
    let dock_rows = [(1_u64, "a"), (2, "b"), (3, "c")].map(|(key, label)| {
        UiValue::Object(Arc::new(
            [
                ("id".into(), key.into()),
                ("label".into(), label.into()),
                ("dirty".into(), (key == 2).into()),
                ("closable".into(), true.into()),
                ("close_label".into(), UiValue::Null),
                ("disabled".into(), false.into()),
                ("reorder_target".into(), UiValue::Null),
            ]
            .into(),
        ))
    });
    for (path, value) in [
        ("accordion_rows", UiValue::List(rows(false).into())),
        ("rows", UiValue::List(rows(false).into())),
        ("tab_rows", UiValue::List(rows(true).into())),
        ("choices", UiValue::List(choices.into())),
        ("dock_rows", UiValue::List(dock_rows.into())),
        ("expanded", vec![1_u64.into(), 3_u64.into()].into()),
        ("accordion_value", 3_u64.into()),
        ("button_action", "press".into()),
        ("multiple", true.into()),
        ("tab_selection", 2_u64.into()),
        ("first_key", 1_u64.into()),
        ("middle", true.into()),
        ("blocked", false.into()),
        ("enabled", false.into()),
        ("radio_selection", 1_u64.into()),
        ("showcase.palette_open", false.into()),
        ("test.palette_open", false.into()),
    ] {
        let path = store.path(path);
        assert!(store.set(path, value));
    }
    let mut ui = FretTester::mount_compiled(
        module,
        template,
        (480.0, 600.0),
        store,
        MountOptions::default(),
    )
    .unwrap();
    ui.pump(Duration::ZERO).unwrap();
    ui
}

fn part(ui: &FretTester, root: &str, role: &str, key: u64) -> NodeId {
    let control = ui.base.control(node(ui, root)).unwrap();
    let state = ui.base.state(control).unwrap();
    state
        .parts()
        .iter()
        .find(|part| {
            part.owner.part.0 == role
                && ui
                    .mounted()
                    .unwrap()
                    .active_prop(&ui.store, part.node, "item_key")
                    == Some(UiValue::U64(key))
        })
        .unwrap_or_else(|| panic!("missing {root}/{role}/{key}"))
        .node
}

fn set(ui: &mut FretTester, path: &str, value: impl Into<UiValue>) {
    let id = ui
        .store
        .find_path(path)
        .or_else(|| ui.mounted()?.state_path(None, path))
        .unwrap();
    let value = value.into();
    assert!(
        ui.store.get(id) == Some(&value) || ui.store.set(id, value),
        "could not inject {path}"
    );
    ui.pump(Duration::ZERO).unwrap();
}

fn button(ui: &FretTester, label: &str) -> NodeId {
    unique(
        ui,
        Finder::Role(SemanticsRole::Button).and(Finder::Label(label)),
    )
}

fn button_gesture_targets(ui: &FretTester, source: &str) -> (NodeId, NodeId, NodeId) {
    let save = button(ui, "Save");
    let commit = button(ui, "Commit");
    let caption = if source == OFFICIAL {
        let captions: Vec<_> = crate::package_fixtures::parts(ui, "caption")
            .filter(|&node| {
                std::iter::successors(ui.tree.parent(node), |&ancestor| ui.tree.parent(ancestor))
                    .any(|ancestor| ancestor == commit)
            })
            .collect();
        let &[caption] = captions.as_slice() else {
            panic!("expected one Commit caption")
        };
        caption
    } else {
        ui.tree.find_by_key(commit, "caption").unwrap()
    };
    (save, commit, caption)
}

fn focus(ui: &mut FretTester, node: NodeId) {
    let root = ui.root();
    assert!(ui.tree.set_focus_in(root, node));
}

fn key(ui: &mut FretTester, code: KeyCode, release: bool) {
    let stroke = KeyStroke::logical(code, Default::default());
    ui.dispatch(if release {
        InputEvent::KeyUp { stroke }
    } else {
        InputEvent::KeyDown {
            stroke,
            repeat: false,
        }
    });
}

fn tap(ui: &mut FretTester, code: KeyCode) {
    key(ui, code.clone(), false);
    key(ui, code, true);
    ui.pump(Duration::ZERO).unwrap();
}

fn tab(ui: &mut FretTester, backward: bool) {
    let stroke = KeyStroke {
        key: KeyCode::Tab,
        modifiers: Modifiers {
            shift: backward,
            ..Default::default()
        },
        physical_key: None,
    };
    ui.dispatch(InputEvent::KeyDown {
        stroke: stroke.clone(),
        repeat: false,
    });
    ui.dispatch(InputEvent::KeyUp { stroke });
}

fn pointer(ui: &mut FretTester, target: NodeId, phase: PointerPhase) {
    let rect = ui.tree.visual_bounds(target).unwrap();
    let point = [rect.x + rect.width / 2.0, rect.y + rect.height / 2.0];
    ui.dispatch(phase.at(PointerId::Mouse, point));
}

fn payloads(ui: &mut FretTester, name: &str) -> Vec<Option<UiValue>> {
    ui.take_output()
        .actions
        .into_iter()
        .map(|action| match action {
            UiAction::Trigger {
                action,
                payload,
                source,
                seat,
                surface,
                tx,
                point: None,
                command_context: None,
                ..
            } if ui.store.action_interner().resolve(action) == Some(name)
                && seat == SeatId::PRIMARY
                && surface == ui.tree.surface_origin(ui.root())
                && tx.0 != 0
                && ui.tree.kind(source).is_some() =>
            {
                payload
            }
            unexpected => panic!("unexpected {name} action: {unexpected:?}"),
        })
        .collect()
}

struct DiscardChanges;

impl TreeChangeHandler for DiscardChanges {
    fn node_added(&mut self, _: &NodeRef<'_>) {}
    fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
    fn node_removed(&mut self, _: &NodeRef<'_>) {}
    fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
}

struct Replay {
    bridge: Accessibility,
    text: TextLayoutCache,
    consumer: Tree,
}

impl Replay {
    const TARGET: GraftTarget = GraftTarget {
        tree_id: TreeId::ROOT,
        scale: 1.0,
    };

    fn new(ui: &FretTester) -> Self {
        let mut bridge = Accessibility::default();
        let mut text = TextLayoutCache::new();
        bridge.set_active(true);
        let [initial]: [_; 1] = bridge
            .update(&ui.tree, ui.root(), &mut text, Self::TARGET)
            .try_into()
            .unwrap();
        Self {
            bridge,
            text,
            consumer: Tree::new(initial, true),
        }
    }

    fn update(&mut self, ui: &FretTester) {
        for update in self
            .bridge
            .update(&ui.tree, ui.root(), &mut self.text, Self::TARGET)
        {
            assert!(update.tree.is_none(), "expected an incremental tree update");
            self.consumer
                .update_and_process_changes(update, &mut DiscardChanges);
        }
    }

    fn get(&self, id: AccessId) -> Option<NodeRef<'_>> {
        self.consumer
            .state()
            .node_by_tree_local_id(id, TreeId::ROOT)
    }

    fn id(&self, node: NodeId) -> AccessId {
        self.bridge
            .published_id(node)
            .unwrap_or_else(|| panic!("unpublished AccessKit node {node:?}"))
    }

    fn node(&self, node: NodeId) -> NodeRef<'_> {
        self.get(self.id(node))
            .unwrap_or_else(|| panic!("missing AccessKit node {node:?}"))
    }

    fn deliver(&self, ui: &mut FretTester, node: NodeId, action: Action) -> bool {
        let Some(target_node) = self.bridge.published_id(node) else {
            return false;
        };
        let result = self.bridge.action(
            &mut ui.tree,
            ActionRequest {
                action,
                target_node,
                target_tree: TreeId::ROOT,
                data: None,
            },
        );
        match result {
            ActionResult::Widget(request) => {
                ui.run_semantic_action(request);
                true
            }
            ActionResult::Handled => true,
            _ => false,
        }
    }
}
