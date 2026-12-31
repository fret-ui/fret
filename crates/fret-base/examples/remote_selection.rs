//! Canonical pre-publish validation for declarative remote selection in `fret-base`.
//!
//! Run with: `cargo run -p fret-base --example remote_selection`

use std::sync::Arc;

use fret_base::{BaseRuntime, Collection, ControlId, PartId, WriteOutcome};
use fret_core::{
    EditMode, EditPhase, InputEvent, KeyCode, KeyStroke, NodeId, SeatId, UiAction, UiTree,
    layout::{LayoutPass, ViewportMetrics},
    semantics::SemanticsActions,
};
use fret_data::{DataStore, PathId, UiBlueprint, UiValue, runtime::MountedBundle};

const TEMPLATE: &str = r#"@fret(1)
struct Tag { id: String; label: String; removable: Bool; reason: String }
struct Candidate { id: String; label: String; disabled: Bool }
extern readonly metadata: List<Tag>
extern readonly page: List<Candidate>
extern readonly results_revision: Int
extern readonly loading: Bool
extern readonly failed: Bool
extern selected: List<String>

export component Main() {
    combobox(
        key: "combo",
        multiple: true,
        local_filter: false,
        value <=> selected,
        selected_items: metadata,
        results_revision: results_revision,
        loading: loading,
        error: failed,
    ) {
        row {
            for tag in selected key tag {
                row {
                    text(tag, item_key: tag, w: 80px, h: 24px) @wire(headless::Combobox::Chip) as export part chip
                    row(item_key: tag, hit: .opaque, w: 16px, h: 24px) @wire(headless::Combobox::ChipRemove) as export part chip_remove
                }
            }
            text_input(key: "search", w: 160px, h: 24px) @wire(headless::Combobox::Input) as export part input
        }
        col(key: "options", w: 240px) @wire(headless::Combobox::Content) as export part content {
            for item in page key item.id {
                text(
                    item.label,
                    item_key: item.id,
                    disabled: item.disabled,
                    selectable: false,
                    hit: .opaque,
                    w: 180px,
                    h: 24px,
                ) @wire(headless::Combobox::Option) as export part option
            }
            text("Loading...", key: "loading") @wire(headless::Combobox::Loading) as export part loading
            text("Failed to load", key: "failure") @wire(headless::Combobox::Failure) as export part failure
            text("No matches", key: "empty") @wire(headless::Combobox::Empty) as export part empty
        }
    }
}
"#;

/// Snapshot captured when issuing one remote search request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RequestToken {
    control: ControlId,
    document: u64,
    query_revision: u64,
    seq: u64,
}

#[derive(Debug, Clone)]
struct CandidateRow {
    id: &'static str,
    label: &'static str,
    disabled: bool,
}

#[derive(Debug, Clone)]
struct RemoteResponse {
    token: RequestToken,
    rows: Vec<CandidateRow>,
    failed: bool,
}

#[derive(Debug, Clone)]
struct SelectedTagMeta {
    id: &'static str,
    label: &'static str,
    removable: bool,
    reason: &'static str,
}

struct StorePaths {
    metadata: PathId,
    page: PathId,
    results_revision: PathId,
    loading: PathId,
    failed: PathId,
    selected: PathId,
}

/// Host coordinator demonstrating pre-publish validation and selection metadata ownership.
struct RemoteHost {
    tree: UiTree,
    store: DataStore,
    runtime: BaseRuntime,
    mount: MountedBundle,
    control: ControlId,
    search: NodeId,
    paths: StorePaths,
    document: u64,
    next_seq: u64,
    active_request: Option<RequestToken>,
    /// Owned exclusively by the selection model; candidate pages never mutate or clear this.
    selection_metadata: Vec<SelectedTagMeta>,
    selected_keys: Vec<&'static str>,
}

impl RemoteHost {
    fn new(document: u64) -> Self {
        let mut store = DataStore::new();
        let paths = StorePaths {
            metadata: store.path("metadata"),
            page: store.path("page"),
            results_revision: store.path("results_revision"),
            loading: store.path("loading"),
            failed: store.path("failed"),
            selected: store.path("selected"),
        };
        let selection_metadata = vec![SelectedTagMeta {
            id: "locked",
            label: "Pinned Tag",
            removable: false,
            reason: "Protected by policy",
        }];
        let selected_keys = vec!["locked"];
        let _ = store.set(paths.metadata, encode_metadata(&selection_metadata));
        let _ = store.set(paths.selected, encode_keys(&selected_keys));
        let _ = store.set(
            paths.page,
            encode_rows(&[CandidateRow {
                id: "initial",
                label: "Initial",
                disabled: false,
            }]),
        );
        let _ = store.set(paths.results_revision, UiValue::I64(0));
        let _ = store.set(paths.loading, false.into());
        let _ = store.set(paths.failed, false.into());

        let catalog = fret_base::builtin_descriptor_catalog().expect("builtin catalog");
        let descriptor = catalog
            .get("fret-base", "combobox")
            .expect("combobox descriptor")
            .try_canonical_json()
            .expect("canonical json");
        let manifest = "[package]\nname='remote_selection'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[controls]\ncatalog='controls.json'";
        let blueprint = UiBlueprint::from_package_files(
            "",
            [
                ("fret.toml".to_owned(), manifest.as_bytes().to_vec()),
                ("main.fret".to_owned(), TEMPLATE.as_bytes().to_vec()),
                (
                    "controls.json".to_owned(),
                    format!("[{descriptor}]").into_bytes(),
                ),
            ],
        )
        .expect("compile blueprint");

        let mut tree = UiTree::new();
        let mut runtime = BaseRuntime::default();
        let mount = runtime
            .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
            .expect("mount blueprint");
        let combo = tree.find_by_key(mount.root(), "combo").expect("combo root");
        let search = tree
            .find_by_key(mount.root(), "search")
            .expect("search input");
        let control = runtime.control(combo).expect("combobox control");
        let mut host = Self {
            tree,
            store,
            runtime,
            mount,
            control,
            search,
            paths,
            document,
            next_seq: 0,
            active_request: None,
            selection_metadata,
            selected_keys,
        };
        host.layout();
        assert!(host.runtime.open_collection(
            &mut host.tree,
            host.mount.root(),
            host.control,
            SeatId::PRIMARY,
        ));
        host.layout();
        assert_eq!(host.collection().results_revision(), Some(0));
        host
    }

    fn collection(&self) -> &Collection {
        self.runtime.collection(self.control).expect("collection")
    }

    fn layout(&mut self) {
        self.tree
            .layout(LayoutPass::new(ViewportMetrics::new([400.0, 300.0])));
    }

    fn flush(&mut self) {
        self.runtime
            .flush(&mut self.tree, &mut self.store, &mut self.mount)
            .expect("flush mount");
        self.layout();
    }

    /// Commits a replacement query into the combobox and issues a new tracked request.
    fn query(&mut self, text: &str) -> RequestToken {
        let len = self
            .collection()
            .inline_input_value()
            .encode_utf16()
            .count();
        if len > 0 {
            assert!(self.tree.set_text_selection_utf16(self.search, [0, len]));
        }
        self.runtime.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            InputEvent::TextCommit(text.into()),
            Default::default(),
        );
        self.start_request()
    }

    /// Starts a new request (also used when retrying the identical committed query).
    fn start_request(&mut self) -> RequestToken {
        self.next_seq += 1;
        let token = RequestToken {
            control: self.control,
            document: self.document,
            query_revision: self.collection().query_revision(),
            seq: self.next_seq,
        };
        self.active_request = Some(token);
        let _ = self.store.set(self.paths.loading, true.into());
        let _ = self.store.set(self.paths.failed, false.into());
        self.flush();
        token
    }

    /// Pre-publish validation: reject stale/foreign responses before mutating the store.
    fn deliver(&mut self, response: RemoteResponse) -> bool {
        let current_revision = self.collection().query_revision();
        let expected = RequestToken {
            control: self.control,
            document: self.document,
            query_revision: current_revision,
            seq: self.next_seq,
        };
        if self.active_request != Some(expected) || response.token != expected {
            return false;
        }
        // Consume the active token so each request accepts at most one terminal response.
        self.active_request = None;
        // Write rows, results_revision, loading, and error together in one batch and flush once.
        let _ = self.store.set(self.paths.page, encode_rows(&response.rows));
        let _ = self.store.set(
            self.paths.results_revision,
            UiValue::I64(i64::try_from(response.token.query_revision).expect("revision fits i64")),
        );
        let _ = self.store.set(self.paths.loading, false.into());
        let _ = self.store.set(self.paths.failed, response.failed.into());
        self.flush();
        true
    }

    fn press_enter_and_accept(&mut self, added: SelectedTagMeta) -> Vec<String> {
        self.runtime.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                repeat: false,
            },
            Default::default(),
        );
        let actions: Vec<_> = self
            .store
            .publish_frame(&mut self.tree, [])
            .expect("publish actions")
            .into_actions()
            .collect();
        let [
            UiAction::SetPath {
                path: p0,
                phase: EditPhase::Begin,
                ..
            },
            commit @ UiAction::SetPath {
                path: p1,
                phase: EditPhase::Commit,
                mode: EditMode::Absolute(UiValue::List(proposed)),
                ..
            },
        ] = actions.as_slice()
        else {
            panic!("expected exactly one Begin+Commit selection proposal, got {actions:?}");
        };
        assert_eq!(*p0, self.paths.selected);
        assert_eq!(*p1, self.paths.selected);
        let edit = self
            .runtime
            .edit_key_for_action(commit)
            .expect("matching edit key");
        let keys: Vec<String> = proposed
            .iter()
            .map(|value| value.as_str().expect("string key").to_owned())
            .collect();

        // Update the host-owned selection model and metadata together on acceptance.
        self.selected_keys.push(added.id);
        self.selection_metadata.push(added);
        let canonical = encode_keys(&self.selected_keys);
        assert!(self.store.set(self.paths.selected, canonical.clone()));
        assert!(self.store.set(
            self.paths.metadata,
            encode_metadata(&self.selection_metadata)
        ));
        let revision = self.store.revision(self.paths.selected).expect("revision");
        assert!(self.runtime.acknowledge_write(
            &mut self.tree,
            &mut self.store,
            edit,
            WriteOutcome::Accepted {
                canonical,
                revision,
            },
        ));
        self.flush();
        keys
    }

    fn parts(&self, name: &'static str) -> Vec<NodeId> {
        self.runtime
            .state(self.control)
            .expect("state")
            .parts()
            .iter()
            .filter(|part| part.owner().part() == PartId(name))
            .map(|part| part.node())
            .collect()
    }
}

fn encode_keys(keys: &[&str]) -> UiValue {
    UiValue::List(keys.iter().copied().map(UiValue::from).collect())
}

fn encode_rows(rows: &[CandidateRow]) -> UiValue {
    UiValue::List(
        rows.iter()
            .map(|row| {
                UiValue::Object(Arc::new(
                    [
                        ("id".into(), row.id.into()),
                        ("label".into(), row.label.into()),
                        ("disabled".into(), row.disabled.into()),
                    ]
                    .into(),
                ))
            })
            .collect(),
    )
}

fn encode_metadata(records: &[SelectedTagMeta]) -> UiValue {
    UiValue::List(
        records
            .iter()
            .map(|record| {
                UiValue::Object(Arc::new(
                    [
                        ("id".into(), record.id.into()),
                        ("label".into(), record.label.into()),
                        ("removable".into(), record.removable.into()),
                        ("reason".into(), record.reason.into()),
                    ]
                    .into(),
                ))
            })
            .collect(),
    )
}

fn main() {
    let mut host = RemoteHost::new(101);

    // 1. Issue queries A -> B -> A (committed query revisions 1, 2, 3).
    let req_1 = host.query("A");
    let req_2 = host.query("B");
    let req_3 = host.query("A");
    assert_eq!(
        [
            req_1.query_revision,
            req_2.query_revision,
            req_3.query_revision
        ],
        [1, 2, 3]
    );
    assert_eq!([req_1.seq, req_2.seq, req_3.seq], [1, 2, 3]);
    assert!(host.collection().loading());

    // 2. Deliver revision 3 first; accepted atomically in one batch + single flush.
    assert!(host.deliver(RemoteResponse {
        token: req_3,
        rows: vec![CandidateRow {
            id: "current",
            label: "Current",
            disabled: false,
        }],
        failed: false,
    }));
    let page_rev_after_3 = host.store.revision(host.paths.page);
    let results_rev_after_3 = host.store.revision(host.paths.results_revision);
    let loading_rev_after_3 = host.store.revision(host.paths.loading);
    let failed_rev_after_3 = host.store.revision(host.paths.failed);
    let metadata_rev_after_3 = host.store.revision(host.paths.metadata);

    // A duplicate terminal delivery with the exact same token must be rejected without mutating store.
    assert!(!host.deliver(RemoteResponse {
        token: req_3,
        rows: vec![CandidateRow {
            id: "duplicate",
            label: "Duplicate 3",
            disabled: false,
        }],
        failed: true,
    }));
    assert_eq!(host.store.revision(host.paths.page), page_rev_after_3);
    assert_eq!(
        host.store.revision(host.paths.results_revision),
        results_rev_after_3
    );
    assert_eq!(host.store.revision(host.paths.loading), loading_rev_after_3);
    assert_eq!(host.store.revision(host.paths.failed), failed_rev_after_3);

    // 3. Deliver late responses 1 and 2; rejected before mutating store or rows.
    for (stale_token, label) in [(req_1, "Stale 1"), (req_2, "Stale 2")] {
        assert!(!host.deliver(RemoteResponse {
            token: stale_token,
            rows: vec![CandidateRow {
                id: "stale",
                label,
                disabled: false,
            }],
            failed: false,
        }));
    }
    assert_eq!(host.store.revision(host.paths.page), page_rev_after_3);
    assert_eq!(host.collection().results_revision(), Some(3));
    assert!(!host.collection().loading());

    // 4. Retry of the identical query keeps query_revision=3 and bumps seq=4.
    let retry_req = host.start_request();
    assert_eq!(retry_req.query_revision, 3);
    assert_eq!(retry_req.seq, 4);
    assert!(!host.deliver(RemoteResponse {
        token: req_3,
        rows: vec![CandidateRow {
            id: "stale",
            label: "Pre-retry",
            disabled: false,
        }],
        failed: false,
    }));
    // Wrong document instance is also rejected before mutating the store.
    assert!(!host.deliver(RemoteResponse {
        token: RequestToken {
            document: 999,
            ..retry_req
        },
        rows: vec![CandidateRow {
            id: "foreign",
            label: "Wrong Doc",
            disabled: false,
        }],
        failed: false,
    }));
    assert!(host.deliver(RemoteResponse {
        token: retry_req,
        rows: vec![CandidateRow {
            id: "current",
            label: "Current",
            disabled: false,
        }],
        failed: false,
    }));
    let retry_stamps = (
        host.store.revision(host.paths.page),
        host.store.revision(host.paths.results_revision),
        host.store.revision(host.paths.loading),
        host.store.revision(host.paths.failed),
    );
    assert!(!host.deliver(RemoteResponse {
        token: retry_req,
        rows: vec![CandidateRow {
            id: "duplicate",
            label: "Duplicate retry",
            disabled: false,
        }],
        failed: true,
    }));
    assert_eq!(
        (
            host.store.revision(host.paths.page),
            host.store.revision(host.paths.results_revision),
            host.store.revision(host.paths.loading),
            host.store.revision(host.paths.failed),
        ),
        retry_stamps
    );
    assert_eq!(
        host.store.revision(host.paths.metadata),
        metadata_rev_after_3
    );

    // 5. Verify "current" is active/available and locked tag metadata remained intact.
    assert!(!host.collection().loading());
    assert_eq!(host.collection().results_revision(), Some(3));
    let active = host
        .tree
        .semantic_node(host.search)
        .expect("search semantics")
        .active_descendant
        .expect("active option");
    assert!(host.tree.is_painted(active));
    assert_eq!(
        host.tree
            .text_content(active)
            .expect("option text")
            .as_str(),
        "Current"
    );
    let locked_chip = host.parts("chip")[0];
    let locked_remove = host.parts("chip_remove")[0];
    assert_eq!(
        host.tree
            .text_content(locked_chip)
            .expect("chip text")
            .as_str(),
        "Pinned Tag"
    );
    assert!(
        !host
            .tree
            .semantic_node(locked_remove)
            .expect("remove semantics")
            .actions
            .contains(SemanticsActions::ACTIVATE)
    );

    // 6. Pressing Enter produces exactly one expected selection including the locked tag.
    let selected = host.press_enter_and_accept(SelectedTagMeta {
        id: "current",
        label: "Current",
        removable: true,
        reason: "",
    });
    assert_eq!(selected, vec!["locked".to_owned(), "current".to_owned()]);
    println!(
        "remote_selection ok: results_revision={:?}, seq={}, selected={selected:?}",
        host.collection().results_revision(),
        host.next_seq,
    );
}
