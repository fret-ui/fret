use fret_base::{BaseRuntime, ControlEvent, ControlInput, EditKey, WriteOutcome};
use fret_core::{
    ChangeSource, InputEvent, KeyCode, NodeId, PointerButton, PointerId, PseudoState, SeatId,
    UiAction, UiTree, layout::LayoutPass, layout::ViewportMetrics, text::TextLayoutCache,
};
use fret_data::{DataStore, UiValue, patch::MountedBlueprint};
use std::time::Duration;

pub(super) const SOURCE: &str = r#"
@fret(1)
action select_leaf() = "select_leaf"
extern one: Bool = "one"
extern two: Bool = "two"
extern show_two: Bool = "show_two"
extern first_open: Bool = "first_open"
extern second_open: Bool = "second_open"
extern third_open: Bool = "third_open"
extern dial_visible: Bool = "dial_visible"
extern replace_trigger: Bool? = "replace_trigger"
extern edit_open: Bool? = "edit_open"
action open_changed(Bool) = "open_changed"
action radio_changed(Bool) = "radio_changed"
component RequestedMenu(key: String, open: Bool) wraps headless::Menu {
    event open_change(Bool)
    menu(key: key, open: open) as export part entry { slot }
}
component RequestedContext(open: Bool) wraps headless::ContextMenu {
    event open_change(Bool)
    context_menu(key: "context", open: open, w: 240px, h: 50px) { slot }
}
component RequestedCheckbox(checked: Bool) wraps headless::MenuItemCheckbox {
    event change(Bool)
    menu_item_checkbox(key: "check", value: checked, a11y_label: "Remember files", h: 32px) as export part entry
}
component RequestedRadio(key: String, checked: Bool, label: String) wraps headless::MenuItemRadio {
    event change(Bool)
    menu_item_radio(key: key, value: checked, a11y_label: label, group: "mode", h: 28px) as export part entry
}
export component Main() {
    col &surface(key: "surface", w: 760px, h: 510px) {
        button &before(key: "before", value: "Before", w: 80px, h: 32px)
        menu_bar &bar(key: "bar", h: 32px) {
            row {
                menu &first(key: "first") @wire(headless::MenuBar::Entry) as export part entry {
                    text &first_trigger(
                        "File",
                        hit: .opaque,
                        key: "first_trigger",
                        a11y_label: "File",
                        w: 88px,
                        h: 32px,
                    ) @wire(headless::Menu::Trigger) as export part trigger
                    col &first_panel(key: "first_panel", w: 132px, h: 100px) @wire(headless::Menu::Content) as export part content {
                        menu &second(key: "second") @wire(headless::Menu::Entry) as export part entry {
                            row &second_trigger(
                                key: "second_trigger",
                                a11y_label: "Recent",
                                w: 132px,
                                h: 32px,
                            ) @wire(headless::Menu::Trigger) as export part trigger
                            col &second_panel(key: "second_panel", w: 132px, h: 96px) @wire(headless::Menu::Content) as export part content {
                                menu &third(key: "third") @wire(headless::Menu::Entry) as export part entry {
                                    row &third_trigger(
                                        key: "third_trigger",
                                        a11y_label: "Projects",
                                        w: 132px,
                                        h: 32px,
                                    ) @wire(headless::Menu::Trigger) as export part trigger
                                    col &third_panel(
                                        key: "third_panel",
                                        w: 138px,
                                        h: 76px,
                                    ) @wire(headless::Menu::Content) as export part content {
                                        scroll_view &scroll(
                                            key: "scroll",
                                            w: 138px,
                                            h: 76px,
                                            axis: .y,
                                            focusable: false,
                                        ) {
                                            col(w: 138px) {
                                                menu_item &leaf(
                                                    key: "leaf",
                                                    a11y_label: "Open project",
                                                    h: 28px,
                                                ) @wire(headless::Menu::Entry) as export part entry {
                                                    on select => emit select_leaf()
                                                }
                                                row &plain(
                                                    key: "plain",
                                                    a11y_label: "Open archive",
                                                    h: 28px,
                                                ) @wire(headless::Menu::Entry) as export part entry
                                                row(h: 240px)
                                            }
                                        }
                                    }
                                }
                                row &other(key: "other", a11y_label: "Old", h: 32px) @wire(headless::Menu::Item) as export part item
                            }
                        }
                        menu_item_checkbox &check(
                            key: "check",
                            a11y_label: "Remember files",
                            w: 132px,
                            h: 32px,
                        ) @wire(headless::Menu::Entry) as export part entry
                        row &disabled(
                            key: "disabled",
                            a11y_label: "Recent duplicates",
                            disabled: true,
                            w: 132px,
                            h: 32px,
                        ) @wire(headless::Menu::Item) as export part item
                    }
                }
                menu &edit(key: "edit") @wire(headless::MenuBar::Entry) as export part entry {
                    text &edit_trigger(
                        "Edit",
                        hit: .opaque,
                        key: "edit_trigger",
                        a11y_label: "Edit",
                        w: 88px,
                        h: 32px,
                    ) @wire(headless::Menu::Trigger) as export part trigger
                    col &edit_panel(key: "edit_panel", w: 120px, h: 60px) @wire(headless::Menu::Content) as export part content {
                        menu_item_radio &one(
                            key: "one",
                            group: "mode",
                            a11y_label: "One",
                            value: one,
                            w: 120px,
                            h: 28px,
                        ) @wire(headless::Menu::Entry) as export part entry
                        if show_two {
                            menu_item_radio &two(
                                key: "two",
                                group: "mode",
                                a11y_label: "Two",
                                value: two,
                                w: 120px,
                                h: 28px,
                            ) @wire(headless::Menu::Entry) as export part entry
                        }
                    }
                }
            }
        }
        button &after(key: "after", value: "After", w: 80px, h: 32px)
        context_menu &context(key: "context", w: 240px, h: 50px) {
            row &context_trigger(
                key: "context_trigger",
                w: 240px,
                h: 50px,
                a11y_label: "Scene",
            ) @wire(headless::ContextMenu::Trigger) as export part trigger
            row &context_panel(key: "context_panel", w: 110px, h: 32px) @wire(headless::ContextMenu::Content) as export part content {
                row(a11y_label: "Rename", w: 110px, h: 32px) @wire(headless::ContextMenu::Entry) as export part entry
            }
        }
        if dial_visible {
            radial_menu &dial(key: "dial", w: 200px, h: 150px) {
                row &east(
                    key: "east",
                    item_key: "east",
                    a11y_label: "East",
                    offset_x: 151px,
                    offset_y: 62px,
                    w: 36px,
                    h: 26px,
                ) @wire(headless::RadialMenu::Item) as export part item
                row &south(
                    key: "south",
                    item_key: "south",
                    a11y_label: "South",
                    offset_x: 82px,
                    offset_y: 111px,
                    w: 36px,
                    h: 26px,
                ) @wire(headless::RadialMenu::Item) as export part item
                row &west(
                    key: "west",
                    item_key: "west",
                    a11y_label: "West",
                    offset_x: 13px,
                    offset_y: 62px,
                    w: 36px,
                    h: 26px,
                ) @wire(headless::RadialMenu::Item) as export part item
                row &north(
                    key: "north",
                    item_key: "north",
                    a11y_label: "North",
                    offset_x: 82px,
                    offset_y: 13px,
                    w: 36px,
                    h: 26px,
                ) @wire(headless::RadialMenu::Item) as export part item
            }
        }
        toolbar &toolbar(key: "toolbar", orientation: .vertical, w: 130px, h: 80px) {
            button &create(key: "create", value: "Create", h: 28px) @wire(headless::Toolbar::Item) as export part item
            button &delete(key: "delete", value: "Delete", h: 28px) @wire(headless::Toolbar::Item) as export part item
        }
    }
}
"#;

pub(super) const CHECK_ITEM: &str = r#"menu_item_checkbox &check(
                            key: "check",
                            a11y_label: "Remember files",
                            w: 132px,
                            h: 32px,
                        ) @wire(headless::Menu::Entry) as export part entry"#;

pub(super) struct Ui {
    pub(super) tree: UiTree,
    pub(super) base: BaseRuntime,
    pub(super) store: DataStore,
    pub(super) mount: MountedBlueprint,
    pub(super) text: TextLayoutCache,
    frame: u64,
}

impl Ui {
    pub(super) fn new(source: &str) -> Self {
        let mut store = DataStore::new();
        for (key, value) in [
            ("one", true),
            ("two", true),
            ("show_two", true),
            ("first_open", false),
            ("second_open", false),
            ("third_open", false),
            ("dial_visible", true),
        ] {
            let path = store.path(key);
            assert!(store.set(path, value.into()));
        }
        for key in ["replace_trigger", "edit_open", "rtl"] {
            store.path(key);
        }
        let (base, tree, store, mount) = crate::common::mount(source, "Main", store);
        let mut ui = Self {
            tree,
            base,
            store,
            mount,
            text: TextLayoutCache::new(),
            frame: 0,
        };
        ui.pump(0);
        ui
    }

    pub(super) fn pump(&mut self, millis: u64) {
        let elapsed = Duration::from_millis(millis);
        self.frame += 1;
        let _ = self.tree.tick_animations(elapsed.as_secs_f32());
        let _ = self.tree.advance_keymap_clock(elapsed);
        self.base
            .advance(&mut self.tree, &mut self.store, self.frame, elapsed);
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        self.tree.layout(
            LayoutPass::new(ViewportMetrics::new([760.0, 510.0])).with_text(&mut self.text, 1.0),
        );
        self.base.sync_layout(&mut self.tree);
    }

    pub(super) fn root(&self) -> NodeId {
        self.mount.root()
    }

    pub(super) fn node(&self, key: &str) -> NodeId {
        self.mount
            .live_nodes()
            .find(|&node| {
                crate::fixture::matches_key(&self.tree, &self.store, &self.mount, node, key)
            })
            .unwrap_or_else(|| panic!("missing {key}"))
    }

    pub(super) fn set(&mut self, key: &str, value: bool) {
        let path = self.store.path(key);
        let _ = self.store.set(path, value.into());
    }

    pub(super) fn value(&self, control: &str) -> &UiValue {
        self.base
            .state(self.base.control(self.node(control)).unwrap())
            .unwrap()
            .accepted_value()
    }

    pub(super) fn activate(&mut self, key: &str, seat: SeatId) -> Option<EditKey> {
        let target = self.node(key);
        let root = self.root();
        self.base.handle(
            &mut self.tree,
            &mut self.store,
            root,
            ControlInput {
                target,
                seat,
                source: ChangeSource::Gamepad,
                event: ControlEvent::Activate,
            },
        )
    }

    pub(super) fn dispatch(&mut self, event: InputEvent) {
        let root = self.root();
        self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            root,
            event,
            Default::default(),
        );
    }

    pub(super) fn key(&mut self, key: KeyCode) {
        self.dispatch(crate::common::key_down(key));
    }

    pub(super) fn center(&self, key: &str) -> [f32; 2] {
        crate::common::center(&self.tree, self.node(key))
    }

    pub(super) fn hover(&mut self, key: &str) {
        self.dispatch(InputEvent::PointerMove {
            id: PointerId::Mouse,
            point: self.center(key),
            delta: [0.0; 2],
        });
    }

    pub(super) fn open(&self, panel: &str) -> bool {
        self.tree.layer_surface(self.node(panel)) == Some(self.root())
            && !self
                .tree
                .pseudo_state(self.node(panel))
                .contains(PseudoState::EXITING)
    }

    pub(super) fn receipt(&mut self, menu: &str, open: bool) -> EditKey {
        self.take_receipt(menu, open)
            .unwrap_or_else(|| panic!("missing request {menu}={open}"))
    }

    pub(super) fn take_receipt(&mut self, menu: &str, open: bool) -> Option<EditKey> {
        let root = self.node(menu);
        self.store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>()
            .iter()
            .find_map(|action| match action {
                UiAction::Trigger {
                    source,
                    payload: Some(UiValue::Bool(value)),
                    ..
                } if *source == root && *value == open => self.base.edit_key_for_action(action),
                _ => None,
            })
    }

    pub(super) fn acknowledge(&mut self, key: EditKey, canonical: bool, revision: u64) -> bool {
        let accepted = self.base.acknowledge_write(
            &mut self.tree,
            &mut self.store,
            key,
            WriteOutcome::Accepted {
                canonical: canonical.into(),
                revision,
            },
        );
        self.pump(0);
        accepted
    }
}

pub(super) fn click_at(ui: &mut Ui, key: &str, id: PointerId, button: PointerButton) {
    let point = ui.center(key);
    ui.dispatch(InputEvent::PointerDown { id, button, point });
    ui.dispatch(InputEvent::PointerUp { id, button, point });
}
