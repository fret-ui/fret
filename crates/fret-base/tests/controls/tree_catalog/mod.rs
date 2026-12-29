use crate::fixture::find_by_key;

use std::{
    num::NonZeroU32,
    sync::{Arc, Mutex},
    time::Duration,
};

use fret_base::{
    BandInsert, BaseRuntime, CONTROL_TAGS, ControlId, ScrollAnchor, SegmentTree, SizeModel,
    TreeRow, TreeView, TreeViewError, TreeViewSkin, UiSurfaceRuntime, VirtualAxis,
};
use fret_core::{
    ChangeSource, EditMode, EditPhase, EventKind, FrameDiagnosticRecord, FrameDiagnosticSink,
    FrameStage, InputEvent, KeyCode, KeyStroke, NavDirection, NodeId, NodeKind, NodeStyle,
    PointerButton, PointerId, SeatId, TreeId, UiAction, UiTree,
    behaviors::RowKey,
    input::{CueId, CueSpec, CueTrigger, DragKindId, DropTarget, DropZone, InputResponse},
    layout::{LayoutPass, Length, Position, ViewportMetrics},
    paint::PaintCache,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsFlags, SemanticsRole},
    text::TextLayoutCache,
};
use fret_data::{
    ActionPermission, BlueprintDraft, DataStore, GpuSurfaceBounds, MountId, SandboxPolicy,
    SurfaceEnvironment, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput},
    parse_blueprint,
    patch::{EnvironmentScope, MountOptions},
    runtime::MountedBundle,
};
use fret_render::DrawList;

const SCENE: &str = r#"
@fret(1)
tokens RowTokens as row_tokens { opacity: Number = 1.0 }
action inscribe(key: String, label: String) = "inscribe"
component Ledger() wraps headless::TreeView {
    event rename(key: String, label: String)
    event drop(sources: List<String>, target: String, zone: String)
    event delete(List<String>)
    event activate(String)
    event expand(key: String, expanded: Bool)
    event select(List<String>)
    tree_view(key: "ledger", row_height: 20, w: 184px, h: 80px) { slot }
}
export component SeedLedger() {
    Ledger &ledger {
        on rename(key: row, label: label) => emit inscribe(key: row, label: label)
        scroll_view &cabinet(key: "cabinet", w: 184px, h: 80px, axis: .y) {
            host_slot &drawers(key: "drawers", w: .fill, h: .fit) @wire(headless::TreeView::Content) as export part content
        }
    }
}
"#;

const ROW_TEMPLATE: &str = r#"
@fret(1)
tokens RowTokens as row_tokens { opacity: Number = 1.0 }
export component HerbariumSlip() wraps headless::TreeView::Item {
    state row_key: String = ""
    state label: String = ""
    row &leaf_mat(key: "leaf_mat", w: 184px, h: 20px, opacity: $row_tokens.opacity)  as export part item {
        row &hinge(key: "hinge", w: 16px, h: 20px) @wire(headless::TreeView::Trigger) as export part trigger
        row &paper(key: "paper", w: 140px, h: 20px) {
            text &species(label, key: "species", w: 70px)
            text &inscription("", key: "inscription", w: 70px, h: 20px) @wire(headless::TreeView::Input) as export part input
        }
    }
}
"#;

fn row_template_body() -> &'static str {
    &ROW_TEMPLATE[ROW_TEMPLATE.find("export component").unwrap()..]
}

fn with_drop_action(source: &str) -> String {
    source
        .replace(
            "@fret(1)",
            "@fret(1)\naction move_rows(sources: List<String>, target: String, zone: String)",
        )
        .replace(
            "Ledger &ledger {",
            "Ledger &ledger {\n        on drop(sources: sources, target: target, zone: zone) => emit move_rows(sources: sources, target: target, zone: zone)",
        )
}

fn with_delete_action(source: &str) -> String {
    source
        .replace("@fret(1)", "@fret(1)\naction remove_rows(List<String>)")
        .replace(
            "Ledger &ledger {",
            "Ledger &ledger {\n        on delete(keys) => emit remove_rows(keys)",
        )
}

struct Scene {
    tree: UiTree,
    store: DataStore,
    runtime: BaseRuntime,
    mount: MountedBundle,
    source: String,
    id: ControlId,
    root: NodeId,
    viewport: NodeId,
    height: f32,
}

impl Scene {
    fn new() -> Self {
        Self::from_source(SCENE)
    }

    fn from_source(source: &str) -> Self {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        for (name, value) in [
            ("selection", UiValue::List([].into())),
            ("skin", UiValue::from("")),
            ("capacity", UiValue::Null),
            ("overscan", UiValue::Null),
        ] {
            let path = store.path(name);
            if value != UiValue::Null {
                assert!(store.set(path, value));
            }
        }
        let mut runtime = BaseRuntime::default();
        let mount = runtime
            .mount(
                &mut tree,
                &mut store,
                parse_blueprint(source).unwrap(),
                "SeedLedger",
                Default::default(),
            )
            .unwrap();
        let (root, viewport) = scene_nodes(&tree, &store, &mount);
        let id = runtime.control(root).unwrap();
        Self {
            tree,
            store,
            runtime,
            mount,
            source: source.to_owned(),
            id,
            root,
            viewport,
            height: 80.0,
        }
    }

    fn set_rows(&mut self, rows: impl IntoIterator<Item = TreeRow>) {
        self.runtime
            .set_tree_view_rows(&mut self.tree, &mut self.store, self.id, rows)
            .unwrap();
    }

    fn install_skin(&mut self, capacity: usize, drag: Option<DragKindId>) {
        let drag = drag.map_or_else(String::new, |kind| format!(", drag_kind: {}", kind.0));
        let source = self.source.replace(
            "row_height: 20",
            &format!(
                "row_height: 20, row_template: \"HerbariumSlip\", row_capacity: {capacity}, row_overscan: 0{drag}"
            ),
        ) + row_template_body();
        self.reload_source(&source).unwrap();
        self.layout();
        self.refresh();
        self.layout();
    }

    fn reload_source(&mut self, source: &str) -> Result<(), fret_data::BlueprintError> {
        self.runtime.reload(
            &mut self.tree,
            &mut self.store,
            &mut self.mount,
            parse_blueprint(source)?,
        )?;
        (self.root, self.viewport) = scene_nodes(&self.tree, &self.store, &self.mount);
        self.id = self.runtime.control(self.root).unwrap();
        self.source = source.to_owned();
        Ok(())
    }

    fn layout(&mut self) {
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([184.0, self.height])));
    }

    fn refresh(&mut self) {
        self.runtime
            .refresh_tree_view(&mut self.tree, &mut self.store, self.id)
            .unwrap();
    }

    fn frame(&mut self) -> bool {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut TextLayoutCache::new(),
                paint_cache: &mut PaintCache::default(),
                draw_list: &mut DrawList::default(),
            },
            &mut self.runtime,
        )
        .step(
            SurfaceFrameInput::new(
                self.mount.root(),
                ViewportMetrics::new([184.0, self.height]),
                1.0,
                0.0,
            ),
            [&mut self.mount],
        )
        .unwrap()
        .motion_busy
    }

    fn view(&self) -> &TreeView {
        self.runtime.tree_view(self.id).unwrap()
    }

    fn dispatch(&mut self, event: InputEvent) -> InputResponse {
        self.runtime.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        )
    }

    fn key(&mut self, key: KeyCode) -> InputResponse {
        self.dispatch(InputEvent::KeyDown {
            stroke: KeyStroke {
                key,
                modifiers: Default::default(),
                physical_key: None,
            },
            repeat: false,
        })
    }

    fn scroll_row(&mut self, index: usize) {
        let offset = [0.0, index as f32 * 20.0];
        let _ = self.tree.set_scroll_offset(self.viewport, offset);
        assert_eq!(
            self.tree.scroll_offset(self.viewport),
            offset,
            "viewport {:?} bounds {:?}, limit {:?}, children {:?}",
            self.viewport,
            self.tree.bounds(self.viewport),
            self.tree.scroll_limit(self.viewport),
            self.tree.children(self.viewport),
        );
        self.refresh();
    }
}

fn scene_nodes(tree: &UiTree, store: &DataStore, mount: &MountedBundle) -> (NodeId, NodeId) {
    let node = |key| {
        mount
            .live_nodes()
            .find(|&node| crate::fixture::matches_key(tree, store, mount, node, key))
            .unwrap()
    };
    (node("ledger"), node("cabinet"))
}

fn row_key(index: usize) -> RowKey {
    format!("specimen-{index}").into()
}

fn child(key: &str, label: &str, parent: &str) -> TreeRow {
    let mut row = TreeRow::new(key, label);
    row.parent = Some(parent.into());
    row
}

mod actions;
mod focus;
mod layout;
mod selection;
mod skin;

fn bind_selection(scene: &mut Scene, keys: &[&str]) {
    let path = scene.store.path("selection");
    assert!(scene.store.set(
        path,
        UiValue::List(keys.iter().copied().map(UiValue::from).collect())
    ));
    scene
        .runtime
        .flush(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
}
