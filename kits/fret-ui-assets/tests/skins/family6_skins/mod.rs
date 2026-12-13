mod grid;
mod studio;
mod table;
mod tree;
mod window_replay;

use accesskit_consumer::{NodeRef, Tree};
use fret_a11y::{
    Accessibility, ActionResult, GraftTarget,
    accesskit::{Action, ActionRequest, NodeId as AccessId, TreeId, TreeUpdate},
};
use fret_base::CONTROL_TAGS;
use fret_core::{InputEvent, KeyCode, KeyStroke, NodeId, text::TextLayoutCache};
use fret_data::DataStore;
use fret_grid::DATA_GRID_TAG;
use fret_table::DATA_TABLE_TAG;
use fret_test::FretTester;

use crate::{craft_harness::mount_tracked, skins::common::IgnoreChanges};

const BANDS: usize = 20;

fn band_key(index: usize) -> String {
    format!("band-{index}")
}

fn mount(source: &'static str) -> FretTester {
    mount_with_store(source, DataStore::new())
}

fn mount_with_store(source: &'static str, store: DataStore) -> FretTester {
    let blueprint = crate::package_fixtures::fixture(source);
    let tags: Vec<_> = CONTROL_TAGS
        .iter()
        .copied()
        .chain([DATA_TABLE_TAG, DATA_GRID_TAG])
        .collect();
    mount_tracked(blueprint, "Main", (320.0, 240.0), &tags, store)
}

fn key(code: KeyCode) -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(code, Default::default()),
        repeat: false,
    }
}

#[cfg(feature = "registry-goldens")]
fn capture_skin(ui: &FretTester, name: &str) {
    use fret_test::golden::CpuGoldenRenderer;

    let Some(directory) = std::env::var_os("FRET_FAMILY6_CAPTURE_DIR") else {
        return;
    };
    let path = std::path::PathBuf::from(directory).join(format!("{name}.png"));
    CpuGoldenRenderer::default()
        .capture(ui)
        .unwrap()
        .assert_golden(&path)
        .unwrap();
}

struct Consumer {
    bridge: Accessibility,
    tree: Tree,
    text: TextLayoutCache,
}

impl Consumer {
    const TARGET: GraftTarget = GraftTarget {
        tree_id: TreeId::ROOT,
        scale: 1.0,
    };

    fn new(ui: &FretTester) -> Self {
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut text = TextLayoutCache::new();
        let [update]: [TreeUpdate; 1] = bridge
            .update(&ui.tree, ui.root(), &mut text, Self::TARGET)
            .try_into()
            .unwrap();
        Self {
            bridge,
            tree: Tree::new(update, true),
            text,
        }
    }

    fn replay(&mut self, ui: &FretTester) {
        for update in self
            .bridge
            .update(&ui.tree, ui.root(), &mut self.text, Self::TARGET)
        {
            assert!(update.tree.is_none(), "expected an incremental update");
            self.tree
                .update_and_process_changes(update, &mut IgnoreChanges);
        }
    }

    fn get(&self, id: AccessId) -> Option<NodeRef<'_>> {
        self.tree.state().node_by_tree_local_id(id, TreeId::ROOT)
    }

    fn id(&self, node: NodeId) -> AccessId {
        self.bridge
            .published_id(node)
            .unwrap_or_else(|| panic!("unpublished AccessKit node {node:?}"))
    }

    fn node(&self, id: AccessId) -> NodeRef<'_> {
        self.get(id)
            .unwrap_or_else(|| panic!("missing AccessKit node {id:?}"))
    }

    fn action(&self, ui: &mut FretTester, id: AccessId, action: Action) -> ActionResult {
        self.bridge.action(
            &mut ui.tree,
            ActionRequest {
                action,
                target_node: id,
                target_tree: TreeId::ROOT,
                data: None,
            },
        )
    }
}

fn shift_page_down() -> InputEvent {
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(
            KeyCode::PageDown,
            fret_core::Modifiers {
                shift: true,
                ..Default::default()
            },
        ),
        repeat: false,
    }
}
