use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    InputEvent, KeyCode, KeyStroke, NodeId, PointerButton, PointerId, UiAction, UiTree,
    layout::{LayoutPass, ViewportMetrics},
};
use fret_data::{
    DataStore, UiValue, parse_blueprint,
    patch::{MountOptions, MountedBlueprint},
};

use super::{BEST_PRACTICES, COOKBOOK, RECIPES, SKILL, fenced_blocks};

struct Panel {
    tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBlueprint,
}

impl Panel {
    fn new(doc: &str, entry: &str) -> Self {
        let source = fenced_blocks(doc, "fret")
            .into_iter()
            .find(|block| block.contains(&format!("component {entry}(")))
            .unwrap();
        let program = parse_blueprint(&source)
            .unwrap()
            .compile(CONTROL_TAGS)
            .unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut base = BaseRuntime::default();
        let mut mount = program
            .mount(
                &mut tree,
                &mut store,
                entry,
                MountOptions {
                    track_changes: true,
                    ..Default::default()
                },
            )
            .unwrap();
        base.attach(&mut tree, &mut store, &mount).unwrap();
        base.flush(&mut tree, &mut store, &mut mount).unwrap();
        Self {
            tree,
            store,
            base,
            mount,
        }
    }

    fn target(&self, label: &str) -> NodeId {
        let mut pending = vec![self.mount.root()];
        while let Some(node) = pending.pop() {
            if [
                self.tree
                    .authored_semantics(node)
                    .and_then(|s| s.label.as_deref()),
                self.tree
                    .control_semantics(node)
                    .and_then(|s| s.label.as_deref()),
            ]
            .into_iter()
            .flatten()
            .any(|s| s == label)
            {
                return node;
            }
            pending.extend_from_slice(self.tree.children(node));
        }
        panic!("no trigger labelled {label}")
    }

    fn activate(&mut self, label: &str, keyboard: bool) -> Vec<(String, Option<UiValue>)> {
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
        let target = self.target(label);
        let root = self.mount.root();
        let events = if keyboard {
            assert!(self.tree.set_focus_in(root, target));
            let stroke = KeyStroke::logical(KeyCode::Enter, Default::default());
            [
                InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat: false,
                },
                InputEvent::KeyUp { stroke },
            ]
        } else {
            let bounds = self.tree.bounds(target).unwrap();
            let point = [
                bounds.x + bounds.width * 0.5,
                bounds.y + bounds.height * 0.5,
            ];
            let id = PointerId::Mouse;
            let button = PointerButton::Primary;
            [
                InputEvent::PointerDown { id, point, button },
                InputEvent::PointerUp { id, point, button },
            ]
        };
        for event in events {
            self.base.dispatch(
                &mut self.tree,
                &mut self.store,
                root,
                event,
                Default::default(),
            );
        }
        let batch = self
            .store
            .publish_frame(&mut self.tree, [&mut self.mount])
            .unwrap();
        self.base
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
        batch
            .into_actions()
            .filter_map(|event| match event {
                UiAction::Trigger {
                    action, payload, ..
                } => Some((
                    self.store
                        .action_interner()
                        .resolve(action)
                        .unwrap()
                        .to_owned(),
                    payload,
                )),
                _ => None,
            })
            .collect()
    }
}

#[test]
fn buttons_emit_once_for_keyboard_and_pointer() {
    for (doc, entry, label, action) in [
        (SKILL, "SettingsPanel", "Save changes", "settings.save"),
        (COOKBOOK, "SavePanel", "Save", "settings.save"),
        (RECIPES, "ChargeHud", "Charge shield", "hud.charge"),
    ] {
        for keyboard in [true, false] {
            let mut panel = Panel::new(doc, entry);
            assert_eq!(
                panel.activate(label, keyboard),
                [(action.into(), None)],
                "{entry} keyboard={keyboard}"
            );
        }
    }
}

#[test]
fn typed_route_recipe_emits_one_profile_push_per_activation() {
    for keyboard in [true, false] {
        let mut panel = Panel::new(RECIPES, "Pages");
        let payload = UiValue::List([UiValue::U64(1), UiValue::U64(42)].into());
        assert_eq!(
            panel.activate("Open profile", keyboard),
            [("nav.push".into(), Some(payload))]
        );
    }
}

#[test]
fn toggle_changes_the_payload_of_the_next_save() {
    let mut panel = Panel::new(RECIPES, "SettingsScreen");
    for keyboard in [false, true] {
        assert!(panel.activate("Toggle export history", keyboard).is_empty());
        let saved = panel.activate("Save settings", !keyboard);
        let [(name, Some(UiValue::Object(fields)))] = saved.as_slice() else {
            panic!("{saved:?}")
        };
        assert_eq!(name, "settings.save");
        assert_eq!(fields["include_history"], UiValue::Bool(!keyboard));
    }
}

#[test]
fn options_publish_selection_and_skip_disabled_items() {
    let mut panel = Panel::new(BEST_PRACTICES, "OptionStackDemo");
    panel.activate("Archive", false);
    panel.target("Primary (selected)");
    panel.activate("Secondary", true);
    panel.target("Secondary (selected)");
    panel.activate("Primary", false);
    panel.target("Primary (selected)");
}

#[test]
fn recipe_triggers_project_focus_outline_and_immediate_press_fill() {
    for (entry, label) in [
        ("SettingsScreen", "Toggle export history"),
        ("SettingsScreen", "Save settings"),
        ("ChargeHud", "Charge shield"),
    ] {
        let mut panel = Panel::new(RECIPES, entry);
        panel
            .tree
            .layout(LayoutPass::new(ViewportMetrics::new([640.0, 480.0])));
        let root = panel.mount.root();
        let target = panel.target(label);
        let resting_bg = panel.tree.style(target).unwrap().background;

        panel.base.dispatch(
            &mut panel.tree,
            &mut panel.store,
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Tab, Default::default()),
                repeat: false,
            },
            Default::default(),
        );
        assert!(panel.tree.set_focus_in(root, target));
        let _ = panel
            .store
            .publish_frame(&mut panel.tree, [&mut panel.mount])
            .unwrap();
        panel
            .base
            .flush(&mut panel.tree, &mut panel.store, &mut panel.mount)
            .unwrap();
        let focused = panel.tree.style(target).unwrap();
        assert!(
            focused
                .decoration
                .as_ref()
                .is_some_and(|d| d.ring_width > 0.0),
            "{entry} / {label} should project a visible focus outline"
        );

        let bounds = panel.tree.bounds(target).unwrap();
        let point = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        panel.base.dispatch(
            &mut panel.tree,
            &mut panel.store,
            root,
            InputEvent::PointerDown {
                id: PointerId::Mouse,
                point,
                button: PointerButton::Primary,
            },
            Default::default(),
        );
        let _ = panel
            .store
            .publish_frame(&mut panel.tree, [&mut panel.mount])
            .unwrap();
        panel
            .base
            .flush(&mut panel.tree, &mut panel.store, &mut panel.mount)
            .unwrap();
        let pressed_bg = panel.tree.style(target).unwrap().background;
        assert_ne!(
            pressed_bg, resting_bg,
            "{entry} / {label} should change fill immediately on press"
        );
    }
}
