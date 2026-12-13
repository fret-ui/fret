use fret_base::BaseRuntime;
use fret_core::{ChangeSource, EditMode, EditPhase, NodeId, PathId, UiTree};
use fret_data::{DataStore, UiValue, parse_blueprint, patch::MountedBlueprint};

use super::HostedSurface;

pub(super) struct PublicationFixture {
    pub(super) ui: HostedSurface,
    pub(super) mount: MountedBlueprint,
    pub(super) source: NodeId,
    pub(super) host_path: PathId,
    pub(super) rows: PathId,
    pub(super) local: PathId,
}

pub(super) fn publication_fixture() -> PublicationFixture {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let host_path = store.path("document.value");
    assert!(store.set(host_path, 0.into()));
    let rows = store.path("rows");
    assert!(store.set(rows, entries(false)));
    let mut controls = BaseRuntime::default();
    let blueprint = parse_blueprint(
        r#"
@fret(1)
extern readonly rows: List<Int>
export component Main() {
    state visible: Bool = false

    col &source(key: "source") {
        if visible { frame(key: "published") }
        for group in [0] key group {
            for item in rows key item @bounded(max: 1) { frame() }
        }
    }
}
"#,
    )
    .unwrap();
    let mount = controls
        .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
        .unwrap();
    let root = mount.root();
    let source = tree.find_by_key(root, "source").unwrap();
    let local = mount.local_path(mount.root_instance(), "visible").unwrap();
    let ui = HostedSurface::new(tree, store, controls, root);
    PublicationFixture {
        ui,
        mount,
        source,
        host_path,
        rows,
        local,
    }
}

pub(super) fn queue_edit(ui: &mut HostedSurface, source: NodeId, path: PathId, value: UiValue) {
    ui.tree.emit_path_edit(
        source,
        path,
        EditMode::Absolute(value),
        EditPhase::Commit,
        ChangeSource::Programmatic,
    );
}

pub(super) fn entries(over_limit: bool) -> UiValue {
    UiValue::from(if over_limit {
        vec![1_i64.into(), 2_i64.into()]
    } else {
        vec![1_i64.into()]
    })
}
