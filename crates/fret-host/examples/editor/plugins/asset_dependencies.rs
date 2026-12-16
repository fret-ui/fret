use std::sync::Arc;

use fret_core::{
    CommandAvailability, KeyChord, KeyCode, KeyStroke, Modifiers, ShortcutStroke, UiValue,
};
use fret_data::{DataStore, FieldKind};
use fret_dockspace::PanelState;
use fret_inspector::asset::AssetReference;

use super::super::panels::{Focus, PanelCommand, PanelContext, Plugin, PluginPanel, Result};

pub const KIND: &str = "AssetDependencies";
pub const KEY: &str = "assets.dependencies";
pub const TOGGLE: &str = "dependencies.toggle";

pub fn registration() -> Plugin {
    Plugin {
        kind: KIND,
        key: KEY,
        title: "Asset dependencies",
        source: include_str!("asset_dependencies.fret"),
        template: "Dependencies",
        state_version: 1,
        factory: |state| {
            let missing_only = match state.map(|s| (s.state_version(), s.opaque_state())) {
                None | Some((0, [])) | Some((1, [0])) => false,
                Some((1, [1])) => true,
                _ => return Err("Invalid asset dependency filter state".into()),
            };
            Ok(Box::new(Dependencies { missing_only }))
        },
        commands: vec![PanelCommand {
            id: TOGGLE,
            label: "Assets · Missing only",
            category: "Assets",
            shortcut: Some(KeyChord::single(ShortcutStroke {
                primary: true,
                stroke: KeyStroke::logical(
                    KeyCode::Character("m".into()),
                    Modifiers {
                        shift: true,
                        ..Default::default()
                    },
                ),
            })),
            available: |ctx, surface| {
                if ctx.focus == Focus::Panel(surface) {
                    CommandAvailability::Enabled
                } else {
                    CommandAvailability::Disabled {
                        reason: Some("Focus Asset dependencies".into()),
                    }
                }
            },
            run: |panel| {
                panel.action(TOGGLE);
            },
        }],
    }
}

struct Dependencies {
    missing_only: bool,
}

impl PluginPanel for Dependencies {
    fn publish(&self, context: PanelContext<'_>, store: &mut DataStore) -> Result<()> {
        let mut rows = Vec::new();
        let mut push = |id: u64, slot: &str, reference: &str, field: &FieldKind| {
            let status = match context.catalog.reference_state(field, reference) {
                AssetReference::Resolved(_) => "Resolved",
                AssetReference::Missing(_) => "Missing",
                AssetReference::Incompatible(_) => "Incompatible",
                _ => return,
            };
            if !self.missing_only || status == "Missing" {
                rows.push(UiValue::Object(Arc::new(
                    [
                        ("id".into(), id.into()),
                        ("slot".into(), slot.into()),
                        ("reference".into(), reference.into()),
                        ("status".into(), status.into()),
                    ]
                    .into_iter()
                    .collect(),
                )));
            }
        };
        push(
            0,
            "Preview mesh",
            context.preview_mesh,
            &FieldKind::Asset {
                types: vec!["Mesh".into()],
            },
        );
        for (index, asset) in context.assets.iter().enumerate() {
            push(index as u64 + 1, asset.slot, &asset.reference, &asset.field);
        }
        for (name, value) in [
            ("dependencies.title", context.title.into()),
            ("dependencies.filter", self.missing_only.into()),
            ("dependencies.rows", UiValue::List(rows.into())),
        ] {
            let path = store.path(name);
            if store.get(path) != Some(&value) && !store.set(path, value) {
                return Err(format!("Failed to publish {name}").into());
            }
        }
        Ok(())
    }

    fn action(&mut self, action: &str) -> bool {
        if action != TOGGLE {
            return false;
        }
        self.missing_only = !self.missing_only;
        true
    }

    fn save(&self) -> Result<PanelState> {
        Ok(PanelState::new(KIND, 1, vec![self.missing_only.into()])?)
    }
}
