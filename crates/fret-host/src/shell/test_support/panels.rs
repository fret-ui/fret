use super::HostedSurface;
use fret_core::{
    NodeId, UiTree,
    layout::{Length, ViewportMetrics},
};
use fret_data::{
    DataStore, UiBlueprint, UiValue, ValueKind,
    frame::SurfaceFrameInput,
    patch::{CustomPropSpec, MountDelta, MountOptions, TagSpec},
    runtime::MountedBundle,
};
use std::collections::HashMap;

pub(super) const KIT_PANEL: TagSpec = TagSpec::new(
    "kit_panel",
    &[CustomPropSpec {
        name: "panel_height",
        kind: ValueKind::I64,
        required: true,
    }],
);
pub(super) const SOURCE: &str = r#"
    @fret(1)

    extern readonly visible: Bool
    extern readonly height: Int

    export component Main() {
        if visible {
            kit_panel &panel(w: 80dp, panel_height: height)
        }
    }
"#;

#[derive(Default)]
pub(super) struct Panels {
    pub(super) heights: HashMap<NodeId, i64>,
}

impl Panels {
    pub(super) fn receive(
        &mut self,
    ) -> impl FnMut(&mut UiTree, &DataStore, &MountedBundle, &MountDelta) + '_ {
        move |tree, store, mount, delta| {
            for id in &delta.removed {
                self.heights.remove(id);
            }
            for &id in delta.spawned.iter().chain(&delta.props_changed) {
                if mount.tag(id) == Some(KIT_PANEL.tag) {
                    let Some(UiValue::I64(height)) = mount.active_prop(store, id, "panel_height")
                    else {
                        panic!("expected the panel's resolved height");
                    };
                    self.heights.insert(id, height);
                    tree.node_mut(id)
                        .unwrap()
                        .edit_style(|style| style.height = Length::Px(height as f32))
                        .unwrap();
                }
            }
        }
    }
}

pub(super) fn fixture(
    blueprint: UiBlueprint,
) -> (HostedSurface, MountedBundle, SurfaceFrameInput, NodeId) {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let height = store.key::<i64>("height");
    let visible = store.key::<bool>("visible");
    assert!(store.set_typed(height, 12));
    assert!(store.set_typed(visible, true));
    let mount = blueprint
        .compile(&[KIT_PANEL])
        .unwrap()
        .mount(
            &mut tree,
            &mut store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    let root = mount.root();
    let panel = tree.children(root)[0];
    let ui = HostedSurface::new(tree, store, Default::default(), root);
    let input = SurfaceFrameInput::new(
        NodeId::default(),
        ViewportMetrics::new([96.0, 80.0]),
        1.0,
        0.0,
    );
    (ui, mount, input, panel)
}
