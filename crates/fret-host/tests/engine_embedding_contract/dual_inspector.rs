use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

use fret_base::{BaseRuntime, CONTROL_TAGS, ControlId, ControlKind, PartId, WriteOutcome};
use fret_core::{
    CollectionTopology, EditMode, EditPhase, FrameClockSample, InputEvent, ItemEligibility,
    KeyCode, KeyStroke, NodeId, PointerButton, PointerId, PseudoState, SeatId, SelectionCore,
    SelectionDelta, UiAction, UiTree, WakeDemand,
    behaviors::{
        Animation, EditHistory, KeyframeTrack, Layer, LayerKind, MotionProperty, OpenPresentation,
        SelectionMode,
    },
    input::PointerPhase,
    layout::ViewportMetrics,
    semantics::{SemanticsActions, SemanticsFlags},
    text::TextLayoutCache,
};
use fret_data::{
    DataStore, FieldKind, PathId, SharedReadStore, UiValue,
    frame::SurfaceFrameInput,
    patch::{CompiledModule, MountOptions},
    runtime::MountedBundle,
};
use fret_host::session::HostedSurface;
use fret_inspector::{
    DocumentId, InspectorController, TargetId, TargetRef,
    asset::{ASSET_PICKER_TAG, AssetCatalog, AssetId, AssetInfo, AssetPicker, AssetPickerConfig},
};

#[allow(dead_code)]
#[path = "../../examples/support/package.rs"]
mod package;

const SHARED_KEY: u64 = 42;
const LOCKED_KEY: u64 = 7;

const LEFT_INSPECTOR_FRET: &str = r#"@fret(1)
import { AppTokens, ChoiceItem, SelectedItem, TagInput, light } from "@fret_ui/app"

extern caption: String
extern summary: String
extern tag_selected: List<RowKey>
extern readonly tag_metadata: List<SelectedItem>
extern readonly tag_items: List<ChoiceItem>
extern readonly tag_results_rev: Int
extern readonly tag_loading: Bool
extern readonly tag_load_error: String

export component Main() {
    col(
        w: 100vw,
        h: 100vh,
        pad: 8dp,
        gap: 6dp,
        bg: $AppTokens.surface.base,
        color: $AppTokens.text.primary,
    ) @theme(apply: light) {
        text_input &search(value: "", w: 200px, h: 24px)
        text &title(caption)
        text &tags(summary)
        frame &popup(w: 120px, h: 40px)
        TagInput(
            key: "tag_input",
            label: "Document Tags",
            remote: true,
            local_filter: false,
            value <=> tag_selected,
            selected_items: tag_metadata,
            items: tag_items,
            results_revision: tag_results_rev,
            loading: tag_loading,
            load_error: tag_load_error,
        )
    }
}
"#;

const RIGHT_INSPECTOR_FRET: &str = r#"@fret(1)
import { studio_dark } from "@fret_ui/studio"
import { StudioTokens } from "@fret_ui/studio/themes"

extern caption: String
extern summary: String
extern picker_open: Bool
extern readonly picker_results_rev: Int
extern readonly picker_loading: Bool
extern readonly asset_picker_rows: VirtualAdapter<AssetRow>

struct AssetOption {
    id: String
    name: String
    asset_type: String
    reference: String
    label: String
}

struct Inventory {
    reference: String = ""
    label: String = ""
    status: String = "empty"
    can_clear: Bool = false
    options: List<AssetOption> = []
    result_extent: Length = 0dp
}

struct AssetRow {
    id: u64
    label: String
    offset: Length
    height: Length
}

action pick_asset(String) = "fret.asset.pick"
action clear_asset() = "fret.asset.clear"

keyframes picker_enter { from { opacity: 0.65 } to { opacity: 1.0 } }
keyframes picker_exit { from { opacity: 1.0 } to { opacity: 0.0 } }

component AssetSearch(
    options: List<AssetOption>,
    results_revision: Int,
    loading: Bool,
    ...root: Props<Layout, Paint, A11y>,
) wraps headless::Combobox {
    event change(asset: String)

    col(
        value: "",
        local_filter: false,
        results_revision: results_revision,
        loading: loading,
        w: 1fr,
        h: 28dp,
        ...root,
    ) {
        text_input(
            key: "asset_search_input",
            w: .fill,
            h: 28dp,
            bg: $StudioTokens.surface.input,
            color: $StudioTokens.text.primary,
            a11y_label: "Search assets",
        ) @wire(headless::Combobox::Input) as part input
        col(
            key: "asset_search_content",
            w: 240dp,
            bg: $StudioTokens.surface.overlay,
        ) @wire(headless::Combobox::Content) as export part content {
            for asset in options key asset.id {
                row(item_key: asset.id, w: .fill, h: 24dp, a11y_label: asset.label) @wire(headless::Combobox::Option) as part option {
                    text(asset.name, w: 1fr, selectable: false)
                }
            }
        }
    }
}

export component Main() {
    state inventory: Inventory = {}

    col(
        w: 100vw,
        h: 100vh,
        pad: 8dp,
        gap: 6dp,
        bg: $StudioTokens.surface.base,
        color: $StudioTokens.text.primary,
    ) @theme(apply: studio_dark) {
        text &title(caption)
        text &tags(summary)
        popover(open <=> picker_open, delegate_open: true, delegate_dismiss: true, w: 280dp) {
            button(key: "picker_trigger", w: 280dp, h: 28dp, a11y_label: "Choose Asset")
                @wire(headless::Popover::Trigger) as part trigger {
                text(inventory.status == "empty" ? "Choose mesh..." : inventory.label, selectable: false)
            }
            asset_picker(
                key: "asset-picker-panel",
                model: inventory,
                w: 288dp,
                bg: $StudioTokens.surface.overlay,
                a11y_label: "Choose a mesh",
            )
                @wire(headless::Popover::Content) as part content
                @animation(
                    frames: picker_enter,
                    duration: 120ms,
                    track: "studio.asset_picker.enter",
                    curve: .ease_out,
                    phase: .enter,
                )
                @animation(
                    frames: picker_exit,
                    duration: 100ms,
                    track: "studio.asset_picker.exit",
                    curve: .ease_in,
                    phase: .exit,
                ) {
                col(w: .fill, gap: 4dp, pad: 6dp) {
                    row(w: .fill, gap: 4dp) {
                        AssetSearch(
                            options: inventory.options,
                            results_revision: picker_results_rev,
                            loading: picker_loading,
                        ) as part search {
                            on change(asset) => emit pick_asset(asset)
                        }
                        button(w: 24dp, h: 24dp, a11y_label: "Clear asset", disabled: !inventory.can_clear)
                            as part clear {
                            on click => emit clear_asset()
                            text("x", selectable: false)
                        }
                    }
                    scroll_view(w: .fill, h: 96dp, axis: .y, a11y_label: "Matching assets")
                        as part results {
                        stack(w: .fill, h: inventory.result_extent) as part result_rows {
                            for asset in @virtual(
                                asset_picker_rows,
                                extent: 24dp,
                                capacity: 8,
                                overscan: 1,
                                when: inventory.result_extent > 0dp,
                            ) {
                                frame(
                                    item_key: f"{asset.id}",
                                    w: .fill,
                                    h: asset.height,
                                    anchor: .top_start,
                                    offset_y: asset.offset,
                                    hit: .opaque,
                                ) as part item {
                                    text(asset.label, w: .fill, selectable: false)
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
"#;

#[derive(Debug, Clone, PartialEq, Eq)]
struct TagMeta {
    key: u64,
    label: &'static str,
    removable: bool,
    reason: &'static str,
}

#[derive(Debug, Clone)]
struct RemovedTag {
    meta: TagMeta,
    index: usize,
}

#[derive(Debug, Default)]
struct TagDocState {
    selected: Vec<TagMeta>,
    history: EditHistory<RemovedTag>,
}

impl TagDocState {
    fn selected_value(&self) -> UiValue {
        UiValue::List(self.selected.iter().map(|t| UiValue::U64(t.key)).collect())
    }

    fn metadata_value(&self) -> UiValue {
        UiValue::List(
            self.selected
                .iter()
                .map(|t| {
                    UiValue::Object(Arc::new(
                        [
                            ("id".into(), UiValue::U64(t.key)),
                            ("label".into(), t.label.into()),
                            ("disabled".into(), false.into()),
                            ("removable".into(), t.removable.into()),
                            ("reason".into(), t.reason.into()),
                        ]
                        .into(),
                    ))
                })
                .collect(),
        )
    }

    fn push_left_to_store(&self, store: &mut DataStore) -> (UiValue, PathId) {
        let selected_path = store.path("tag_selected");
        let meta_path = store.path("tag_metadata");
        let canonical = self.selected_value();
        let _ = store.set(selected_path, canonical.clone());
        let _ = store.set(meta_path, self.metadata_value());
        (canonical, selected_path)
    }
}

fn choice_items(items: &[(u64, &str)]) -> UiValue {
    UiValue::List(
        items
            .iter()
            .map(|&(id, label)| {
                UiValue::Object(Arc::new(
                    [
                        ("id".into(), UiValue::U64(id)),
                        ("label".into(), label.into()),
                        ("disabled".into(), false.into()),
                    ]
                    .into(),
                ))
            })
            .collect(),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AssetSearchToken {
    control: ControlId,
    document: DocumentId,
    query_revision: u64,
    seq: u64,
}

#[derive(Default)]
struct DeterministicClock {
    epoch: u64,
    monotonic_ns: u64,
}

impl DeterministicClock {
    fn step(
        &mut self,
        ui: &mut HostedSurface,
        mount: &mut MountedBundle,
        ms: u64,
        text: &mut TextLayoutCache,
    ) {
        self.epoch += 1;
        self.monotonic_ns += ms * 1_000_000;
        let sample = FrameClockSample {
            frame_epoch: self.epoch,
            dt_seconds: ms as f32 / 1000.0,
            monotonic_ns: self.monotonic_ns,
        };
        let input = SurfaceFrameInput::new(
            ui.root,
            ViewportMetrics::new([520., 400.]),
            1.,
            sample.dt_seconds,
        )
        .with_clock(sample);
        ui.step(input, text, [mount]).unwrap();
    }
}

struct Page([u32; 2]);
impl CollectionTopology<u32> for Page {
    fn eligibility(&self, key: &u32) -> ItemEligibility {
        if self.0.contains(key) {
            ItemEligibility::all()
        } else {
            ItemEligibility::empty()
        }
    }
    fn presentation_order<'a>(&'a self) -> impl DoubleEndedIterator<Item = &'a u32>
    where
        u32: 'a,
    {
        self.0.iter()
    }
}

fn reopen_mid_exit(tree: &mut UiTree, root: NodeId, popup: NodeId) {
    let layer = Layer::new(popup, LayerKind::Popover);
    tree.set_exit_animation(
        popup,
        Some(Arc::new(Animation {
            tracks: vec![
                KeyframeTrack::new(
                    MotionProperty::Opacity,
                    vec![(0., 1.0.into()), (1., 0.0.into())],
                )
                .unwrap(),
            ],
            ..Default::default()
        })),
    );
    let old = tree
        .open_presentation(OpenPresentation::surface(root, layer))
        .unwrap();
    assert!(tree.start_exit(popup));
    assert!(tree.tick_animations(0.5));
    assert!(tree.pseudo_state(popup).contains(PseudoState::EXITING));
    let new = tree
        .open_presentation(OpenPresentation::surface(root, layer))
        .unwrap();
    assert_ne!(old, new);
    assert!(!tree.close_presentation(old));
    let _ = tree.tick_animations(1.);
    assert_eq!(tree.opening_id(popup), Some(new));
    assert!(!tree.has_active_animations());
    assert!(tree.close_presentation(new));
}

struct Document {
    tags: SelectionCore<u32>,
    history: EditHistory<u32>,
    tag_state: TagDocState,
    catalog: AssetCatalog,
}

type Documents = std::collections::BTreeMap<TargetRef, Document>;

struct CaptionRequest {
    target: TargetRef,
    revision: u64,
}

struct Pane {
    controller: InspectorController,
    ui: HostedSurface,
    mount: MountedBundle,
    wakes: Arc<AtomicUsize>,
    clock: DeterministicClock,
    text: TextLayoutCache,
}

impl Pane {
    fn target(&self) -> TargetRef {
        self.controller.targets()[0]
    }

    fn flush(&mut self) {
        self.ui
            .controls
            .flush(&mut self.ui.tree, &mut self.ui.store, &mut self.mount)
            .unwrap();
    }

    fn step_ms(&mut self, ms: u64) {
        self.clock
            .step(&mut self.ui, &mut self.mount, ms, &mut self.text);
    }

    fn show_tags(&mut self, docs: &Documents, expected: &str) {
        let target = self.target();
        let doc = &docs[&target];
        let summary = format!(
            "{}:{}:{}",
            target.document.0,
            doc.tags.len(),
            doc.history.undo_len()
        );
        let path = self.ui.store.path("summary");
        let _ = self.ui.store.set(path, summary.into());
        self.flush();
        let node = self.mount.named_node("tags").unwrap();
        assert_eq!(self.ui.tree.text_content(node).unwrap().as_str(), expected);
    }

    fn request(&self) -> CaptionRequest {
        let store = &self.ui.store;
        let path = store.find_path("caption").unwrap();
        CaptionRequest {
            target: self.target(),
            revision: store.inspect_path(path).unwrap().revision.unwrap(),
        }
    }

    fn deliver(&mut self, request: &CaptionRequest, caption: &str) -> bool {
        if self.target() != request.target {
            return false;
        }
        let path = self.ui.store.find_path("caption").unwrap();
        self.ui
            .store
            .edit_inspected_path_if_revision(path, request.revision, caption.into())
            .unwrap_or(false)
    }
}

fn compile_left() -> Arc<CompiledModule> {
    package::compile(
        "left_inspector.fret",
        &[("left_inspector.fret", LEFT_INSPECTOR_FRET)],
        &[("app", "fret-ui-app"), ("icons", "fret-ui-icons")],
        CONTROL_TAGS,
    )
    .unwrap()
    .compile(CONTROL_TAGS)
    .unwrap()
}

fn compile_right() -> Arc<CompiledModule> {
    let tags = [CONTROL_TAGS, &[ASSET_PICKER_TAG]].concat();
    package::compile(
        "right_inspector.fret",
        &[("right_inspector.fret", RIGHT_INSPECTOR_FRET)],
        &[("studio", "fret-ui-studio"), ("icons", "fret-ui-icons")],
        &tags,
    )
    .unwrap()
    .compile(&tags)
    .unwrap()
}

fn find_combobox(mount: &MountedBundle, controls: &BaseRuntime) -> ControlId {
    mount
        .live_nodes()
        .find_map(|node| {
            let id = controls.control(node)?;
            (controls.state(id)?.spec().kind == ControlKind::Combobox).then_some(id)
        })
        .expect("mounted combobox control")
}

fn keyed_part(
    pane: &Pane,
    control: ControlId,
    part_name: &'static str,
    key: u64,
) -> Option<NodeId> {
    pane.ui
        .controls
        .state(control)?
        .parts()
        .iter()
        .find(|part| {
            part.owner.part == PartId(part_name)
                && pane
                    .mount
                    .active_prop(&pane.ui.store, part.node, "item-key")
                    == Some(UiValue::U64(key))
        })
        .map(|part| part.node)
}

fn collect_text(tree: &UiTree, root: NodeId, out: &mut String) {
    if let Some(text) = tree.text_content(root) {
        out.push_str(text.as_str());
    }
    for &child in tree.children(root) {
        collect_text(tree, child, out);
    }
}

fn click_center(pane: &mut Pane, node: NodeId) {
    let rect = pane.ui.tree.bounds(node).expect("node bounds");
    let point = [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5];
    for phase in [
        PointerPhase::Down(PointerButton::Primary),
        PointerPhase::Up(PointerButton::Primary),
    ] {
        let _ = pane.ui.controls.dispatch(
            &mut pane.ui.tree,
            &mut pane.ui.store,
            pane.ui.root,
            phase.at(PointerId::Mouse, point),
            Default::default(),
        );
    }
}

fn commit_query(pane: &mut Pane, combo: ControlId, input: NodeId, text: &str) -> u64 {
    let len = pane
        .ui
        .controls
        .collection(combo)
        .unwrap()
        .inline_input_value()
        .encode_utf16()
        .count();
    if len > 0 {
        assert!(pane.ui.tree.set_text_selection_utf16(input, [0, len]));
    }
    let _ = pane.ui.controls.dispatch(
        &mut pane.ui.tree,
        &mut pane.ui.store,
        pane.ui.root,
        InputEvent::TextCommit(text.into()),
        Default::default(),
    );
    pane.ui.controls.collection(combo).unwrap().query_revision()
}

pub(super) fn run_t09() {
    let [a, b] = [1, 2].map(|id| TargetRef {
        document: DocumentId(id),
        target: TargetId(7),
    });
    let mut pinned = InspectorController::default();
    pinned.pin_target(a);
    let mut following = InspectorController::default();
    following.set_selection(a.document, [a.target]);

    let publisher = SharedReadStore::new();
    assert!(publisher.set("caption", "first".into()));

    let left_module = compile_left();
    let right_module = compile_right();

    let catalog_a = AssetCatalog::new([
        AssetInfo {
            id: AssetId(SHARED_KEY),
            reference: "meshes/doc_a/oak.mesh".into(),
            name: "DocA_OakMesh".into(),
            asset_type: "Mesh".into(),
        },
        AssetInfo {
            id: AssetId(99),
            reference: "meshes/doc_a/pine.mesh".into(),
            name: "DocA_PineMesh".into(),
            asset_type: "Mesh".into(),
        },
    ])
    .unwrap();
    let catalog_b = AssetCatalog::new([
        AssetInfo {
            id: AssetId(SHARED_KEY),
            reference: "meshes/doc_b/basalt.mesh".into(),
            name: "DocB_BasaltMesh".into(),
            asset_type: "Mesh".into(),
        },
        AssetInfo {
            id: AssetId(99),
            reference: "meshes/doc_b/granite.mesh".into(),
            name: "DocB_GraniteMesh".into(),
            asset_type: "Mesh".into(),
        },
    ])
    .unwrap();

    let doc_a_tags = TagDocState {
        selected: vec![
            TagMeta {
                key: LOCKED_KEY,
                label: "Locked Tag (Doc A)",
                removable: false,
                reason: "Pinned on Doc A",
            },
            TagMeta {
                key: SHARED_KEY,
                label: "Alpha Tag (Doc A)",
                removable: true,
                reason: "",
            },
        ],
        history: EditHistory::default(),
    };
    let doc_b_tags = TagDocState {
        selected: vec![TagMeta {
            key: SHARED_KEY,
            label: "Beta Tag (Doc B)",
            removable: false,
            reason: "Read-only on Doc B",
        }],
        history: EditHistory::default(),
    };
    let mut docs = Documents::from([
        (
            a,
            Document {
                tags: SelectionCore::new(SelectionMode::Multiple),
                history: EditHistory::default(),
                tag_state: doc_a_tags,
                catalog: catalog_a,
            },
        ),
        (
            b,
            Document {
                tags: SelectionCore::new(SelectionMode::Multiple),
                history: EditHistory::default(),
                tag_state: doc_b_tags,
                catalog: catalog_b,
            },
        ),
    ]);

    let make_pane = |controller, module: &Arc<CompiledModule>, seed: &dyn Fn(&mut DataStore)| {
        let mut store = DataStore::with_fallback(&publisher);
        seed(&mut store);
        let mut tree = UiTree::new();
        let mount = module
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
        let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
        ui.controls
            .attach(&mut ui.tree, &mut ui.store, &mount)
            .unwrap();
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = wakes.clone();
        ui.store.set_fallback_waker(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        let mut pane = Pane {
            controller,
            ui,
            mount,
            wakes,
            clock: DeterministicClock::default(),
            text: TextLayoutCache::new(),
        };
        pane.flush();
        pane
    };

    let mut left = make_pane(pinned, &left_module, &|store| {
        let p = store.path("summary");
        let _ = store.set(p, "".into());
        docs[&a].tag_state.push_left_to_store(store);
        let p = store.path("tag_items");
        let _ = store.set(p, choice_items(&[(SHARED_KEY, "Alpha Tag (Doc A)")]));
        let p = store.path("tag_results_rev");
        let _ = store.set(p, UiValue::I64(0));
        let p = store.path("tag_loading");
        let _ = store.set(p, false.into());
        let p = store.path("tag_load_error");
        let _ = store.set(p, "".into());
    });
    let mut right = make_pane(following, &right_module, &|store| {
        let p = store.path("summary");
        let _ = store.set(p, "".into());
        let p = store.path("picker_open");
        let _ = store.set(p, false.into());
        let p = store.path("picker_results_rev");
        let _ = store.set(p, UiValue::I64(0));
        let p = store.path("picker_loading");
        let _ = store.set(p, false.into());
    });

    // Attach real fret_inspector::AssetPicker to right pane.
    let picker_panel = right
        .ui
        .tree
        .find_by_key(right.ui.root, "asset-picker-panel")
        .unwrap();
    let mut picker = AssetPicker::attach(
        &mut right.ui.tree,
        &mut right.ui.store,
        &mut right.ui.controls,
        &right.mount,
        picker_panel,
        AssetPickerConfig::default(),
    )
    .unwrap();
    let mesh_field = FieldKind::Asset {
        types: vec!["Mesh".into()],
    };
    picker
        .refresh(
            &mut right.ui.tree,
            &mut right.ui.store,
            &mut right.ui.controls,
            &mut right.mount,
            &docs[&a].catalog,
            &mesh_field,
            "",
        )
        .unwrap();

    // Existing search occupant + IME commit check on left pane.
    let old = left.mount.named_node("search").unwrap();
    let occupant = left.ui.tree.occupant_id(old).unwrap();
    crate::preedit(&mut left.ui.tree, left.ui.root, old);
    assert!(
        left.ui
            .tree
            .dispatch(
                left.ui.root,
                InputEvent::TextCommit("中文".into()),
                Default::default()
            )
            .consumed
    );
    assert_eq!(left.ui.tree.text_edit(old).unwrap().draft(), "中文");
    assert!(right.ui.tree.focused().is_none());

    // Initial layout on both panes (deterministic clock at t=0).
    left.step_ms(0);
    right.step_ms(0);

    // --- Scenario (1): Left pane TagInput IME preedit while remote result arrives ---
    let tag_combo = find_combobox(&left.mount, &left.ui.controls);
    let tag_input = left
        .ui
        .controls
        .state(tag_combo)
        .unwrap()
        .part(PartId("input"))
        .unwrap();
    assert_eq!(
        left.ui
            .controls
            .collection(tag_combo)
            .unwrap()
            .results_revision(),
        Some(0)
    );
    assert!(left.ui.controls.open_collection(
        &mut left.ui.tree,
        left.ui.root,
        tag_combo,
        SeatId::PRIMARY,
    ));
    assert!(left.ui.tree.set_focus_in(left.ui.root, tag_input));
    left.step_ms(0);
    let mut left_a11y = left.ui.tree.subscribe_a11y_announcements(left.ui.root);
    let mut right_a11y = right.ui.tree.subscribe_a11y_announcements(right.ui.root);

    let rev1 = commit_query(&mut left, tag_combo, tag_input, "alp");
    assert_eq!(rev1, 1);
    let p = left.ui.store.path("tag_loading");
    let _ = left.ui.store.set(p, true.into());
    left.flush();

    // Enter IME preedit while remote result for rev 1 arrives.
    let _ = left.ui.controls.dispatch(
        &mut left.ui.tree,
        &mut left.ui.store,
        left.ui.root,
        InputEvent::ImePreedit {
            text: "汉".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    assert!(left.ui.tree.marked_range_utf16(tag_input).is_some());
    for (name, val) in [
        (
            "tag_items",
            choice_items(&[(SHARED_KEY, "Alpha Tag (Doc A)")]),
        ),
        ("tag_results_rev", UiValue::I64(1)),
        ("tag_loading", false.into()),
        ("tag_load_error", "".into()),
    ] {
        let p = left.ui.store.path(name);
        let _ = left.ui.store.set(p, val);
    }
    left.flush();
    assert!(left_a11y.pull(&left.ui.tree).is_empty());

    // Cancel IME preedit -> announces once on publication, no duplicate.
    let _ = left.ui.controls.dispatch(
        &mut left.ui.tree,
        &mut left.ui.store,
        left.ui.root,
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    assert!(left_a11y.pull(&left.ui.tree).is_empty());
    left.flush();
    let announced = left_a11y.pull(&left.ui.tree);
    assert_eq!(announced.len(), 1);
    assert_eq!(announced[0].text, "1 result available");
    left.flush();
    assert!(left_a11y.pull(&left.ui.tree).is_empty());

    // Same-batch empty preedit + TextCommit discards obsolete failure, commits cleanly.
    // Commit directly (without rewriting selection while AwaitCommit is active) -> rev 2.
    let _ = left.ui.controls.dispatch(
        &mut left.ui.tree,
        &mut left.ui.store,
        left.ui.root,
        InputEvent::TextCommit("x".into()),
        Default::default(),
    );
    let rev2 = left
        .ui
        .controls
        .collection(tag_combo)
        .unwrap()
        .query_revision();
    assert_eq!(rev2, 2);
    let p = left.ui.store.path("tag_loading");
    let _ = left.ui.store.set(p, true.into());
    left.flush();
    let _ = left.ui.controls.dispatch(
        &mut left.ui.tree,
        &mut left.ui.store,
        left.ui.root,
        InputEvent::ImePreedit {
            text: "字".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    for (name, val) in [
        ("tag_items", choice_items(&[])),
        ("tag_results_rev", UiValue::I64(2)),
        ("tag_loading", false.into()),
        ("tag_load_error", "Timeout".into()),
    ] {
        let p = left.ui.store.path(name);
        let _ = left.ui.store.set(p, val);
    }
    left.flush();
    assert!(left_a11y.pull(&left.ui.tree).is_empty());
    let _ = left.ui.controls.dispatch(
        &mut left.ui.tree,
        &mut left.ui.store,
        left.ui.root,
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    let _ = left.ui.controls.dispatch(
        &mut left.ui.tree,
        &mut left.ui.store,
        left.ui.root,
        InputEvent::TextCommit("a".into()),
        Default::default(),
    );
    left.flush();
    assert_eq!(
        left.ui
            .controls
            .collection(tag_combo)
            .unwrap()
            .query_revision(),
        3
    );
    assert!(left_a11y.pull(&left.ui.tree).is_empty());
    for (name, val) in [
        (
            "tag_items",
            choice_items(&[(SHARED_KEY, "Alpha Tag (Doc A)")]),
        ),
        ("tag_results_rev", UiValue::I64(3)),
        ("tag_loading", false.into()),
        ("tag_load_error", "".into()),
    ] {
        let p = left.ui.store.path(name);
        let _ = left.ui.store.set(p, val);
    }
    left.flush();
    let announced = left_a11y.pull(&left.ui.tree);
    assert_eq!(announced.len(), 1);
    assert_eq!(announced[0].text, "1 result available");
    assert!(right_a11y.pull(&right.ui.tree).is_empty());
    assert!(right.ui.tree.focused().is_none());

    // Close TagInput popup cleanly so its enter/exit motion doesn't interfere.
    let tag_content = left
        .ui
        .controls
        .state(tag_combo)
        .unwrap()
        .part(PartId("content"))
        .unwrap();
    let _ = left.ui.tree.close_layer(tag_content);
    left.step_ms(0);

    // --- Existing SelectionCore/EditHistory check + doc A -> B switch ---
    let Document { tags, history, .. } = docs.get_mut(&left.target()).unwrap();
    let mut delta = SelectionDelta::default();
    let first = Page([11, 12]);
    let second = Page([21, 22]);
    tags.add(&11, &first, &mut delta);
    tags.add(&12, &first, &mut delta);
    tags.add(&21, &second, &mut delta);
    assert_eq!(tags.len(), 3);
    tags.remove(&11, &mut delta);
    history.push(11);
    assert!(!tags.contains(&11));
    left.show_tags(&docs, "1:2:1");
    right.show_tags(&docs, "1:2:1");

    // --- Scenario (2): Right pane AssetPicker doc A -> B switch with in-flight search ---
    let picker_open_path = right.ui.store.path("picker_open");
    let _ = right.ui.store.set(picker_open_path, true.into());
    right.step_ms(0);
    right.step_ms(160);
    assert!(right.ui.tree.layers().contains(picker_panel));

    let picker_search = right.ui.controls.control(picker.parts().search).unwrap();
    let picker_input = right
        .ui
        .controls
        .state(picker_search)
        .unwrap()
        .part(PartId("input"))
        .unwrap();
    assert!(right.ui.tree.set_focus_in(right.ui.root, picker_input));
    // Focus stays isolated between left and right panes.
    assert_eq!(left.ui.tree.focused(), Some(tag_input));
    assert_eq!(right.ui.tree.focused(), Some(picker_input));

    let mut asset_seq = 0_u64;
    let q_a = commit_query(&mut right, picker_search, picker_input, "oak");
    asset_seq += 1;
    let req_a = AssetSearchToken {
        control: picker_search,
        document: a.document,
        query_revision: q_a,
        seq: asset_seq,
    };
    let p = right.ui.store.path("picker_loading");
    let _ = right.ui.store.set(p, true.into());
    right.flush();
    assert!(
        right
            .ui
            .controls
            .collection(picker_search)
            .unwrap()
            .loading()
    );

    let stale_follow = right.request();
    left.controller.set_selection(b.document, [b.target]);
    right.controller.set_selection(b.document, [b.target]);
    assert_eq!(left.controller.targets(), [a]);
    assert_eq!(right.controller.targets(), [b]);
    // Focus stays isolated across panes after switching doc A -> B.
    assert_eq!(left.ui.tree.focused(), Some(tag_input));
    assert_eq!(right.ui.tree.focused(), Some(picker_input));
    assert!(!right.deliver(&stale_follow, "late A"));
    right.show_tags(&docs, "2:0:0");

    // Trigger search on doc B while doc A's request is still in flight.
    let q_b = commit_query(&mut right, picker_search, picker_input, "basalt");
    assert_eq!(q_b, q_a + 1);
    asset_seq += 1;
    let req_b = AssetSearchToken {
        control: picker_search,
        document: b.document,
        query_revision: q_b,
        seq: asset_seq,
    };
    let mut active_asset_req = Some(req_b);
    let p = right.ui.store.path("picker_loading");
    let _ = right.ui.store.set(p, true.into());
    right.flush();
    assert!(right_a11y.pull(&right.ui.tree).is_empty());

    let mut deliver_asset = |pane: &mut Pane,
                             picker: &mut AssetPicker,
                             token: AssetSearchToken,
                             catalog: &AssetCatalog|
     -> bool {
        let expected = AssetSearchToken {
            control: picker_search,
            document: pane.target().document,
            query_revision: pane
                .ui
                .controls
                .collection(picker_search)
                .unwrap()
                .query_revision(),
            seq: asset_seq,
        };
        if active_asset_req != Some(expected) || token != expected {
            return false;
        }
        active_asset_req = None;
        let rev_path = pane.ui.store.path("picker_results_rev");
        let load_path = pane.ui.store.path("picker_loading");
        let _ = pane
            .ui
            .store
            .set(rev_path, UiValue::I64(token.query_revision as i64));
        let _ = pane.ui.store.set(load_path, false.into());
        picker
            .refresh(
                &mut pane.ui.tree,
                &mut pane.ui.store,
                &mut pane.ui.controls,
                &mut pane.mount,
                catalog,
                &mesh_field,
                "",
            )
            .unwrap();
        true
    };

    // Deliver stale A WHILE B is still in flight: must be rejected without consuming B's token.
    let rev_path = right.ui.store.path("picker_results_rev");
    let load_path = right.ui.store.path("picker_loading");
    let stamps_before_b = (
        right.ui.store.revision(rev_path),
        right.ui.store.revision(load_path),
    );
    assert!(!deliver_asset(
        &mut right,
        &mut picker,
        req_a,
        &docs[&a].catalog
    ));
    assert_eq!(
        (
            right.ui.store.revision(rev_path),
            right.ui.store.revision(load_path),
        ),
        stamps_before_b
    );
    assert!(
        right
            .ui
            .controls
            .collection(picker_search)
            .unwrap()
            .loading()
    );
    assert!(
        right_a11y.pull(&right.ui.tree).is_empty(),
        "stale doc A while doc B is in flight must not emit an announcement"
    );

    // Deliver B (accepted, consuming its token), then late A and duplicate B (both rejected).
    assert!(deliver_asset(
        &mut right,
        &mut picker,
        req_b,
        &docs[&b].catalog
    ));
    let right_b_announced = right_a11y.pull(&right.ui.tree);
    assert_eq!(right_b_announced.len(), 1, "{right_b_announced:?}");
    assert_eq!(right_b_announced[0].text, "1 result available");
    let stamps_after_b = (
        right.ui.store.revision(rev_path),
        right.ui.store.revision(load_path),
    );
    assert!(!deliver_asset(
        &mut right,
        &mut picker,
        req_a,
        &docs[&a].catalog
    ));
    assert!(!deliver_asset(
        &mut right,
        &mut picker,
        req_b,
        &docs[&b].catalog
    ));
    assert_eq!(
        (
            right.ui.store.revision(rev_path),
            right.ui.store.revision(load_path),
        ),
        stamps_after_b
    );
    assert!(
        right_a11y.pull(&right.ui.tree).is_empty(),
        "late doc A rejection must not emit an announcement"
    );
    // Focus stays isolated across panes after late doc A delivery.
    assert_eq!(left.ui.tree.focused(), Some(tag_input));
    assert_eq!(right.ui.tree.focused(), Some(picker_input));
    right.step_ms(0);
    picker
        .refresh_layout(
            &mut right.ui.tree,
            &mut right.ui.store,
            &mut right.ui.controls,
            &mut right.mount,
        )
        .unwrap();
    right.step_ms(0);
    assert!(right_a11y.pull(&right.ui.tree).is_empty());

    let search_state = right.ui.controls.collection(picker_search).unwrap();
    assert!(!search_state.loading());
    assert_eq!(search_state.results_revision(), Some(q_b));
    assert_eq!(picker.result_count(), 1);
    let mut right_row_text = String::new();
    let right_row = picker
        .result_row(&right.ui.tree, AssetId(SHARED_KEY))
        .expect("doc B shared RowKey row");
    collect_text(&right.ui.tree, right_row, &mut right_row_text);
    assert!(
        right_row_text.contains("DocB_BasaltMesh"),
        "expected DocB_BasaltMesh, got {right_row_text:?}"
    );
    assert!(!right_row_text.contains("DocA_OakMesh"));

    // --- Scenario (3): Tag removal on doc A (locked protected, removable removed) + undo ---
    left.step_ms(200);
    let locked_chip = keyed_part(&left, tag_combo, "chip", LOCKED_KEY).unwrap();
    let locked_remove = keyed_part(&left, tag_combo, "chip_remove", LOCKED_KEY).unwrap();
    let shared_chip = keyed_part(&left, tag_combo, "chip", SHARED_KEY).unwrap();
    let shared_remove = keyed_part(&left, tag_combo, "chip_remove", SHARED_KEY).unwrap();
    assert_eq!(
        left.ui.tree.text_content(locked_chip).unwrap().as_str(),
        "Locked Tag (Doc A)"
    );
    assert_eq!(
        left.ui.tree.text_content(shared_chip).unwrap().as_str(),
        "Alpha Tag (Doc A)"
    );
    let locked_sem = left.ui.tree.semantic_node(locked_remove).unwrap();
    assert!(locked_sem.flags.contains(SemanticsFlags::DISABLED));
    assert!(!locked_sem.actions.contains(SemanticsActions::ACTIVATE));
    // Clicking locked tag's remove button does nothing.
    click_center(&mut left, locked_remove);
    let locked_actions: Vec<_> = left
        .ui
        .store
        .publish_frame(&mut left.ui.tree, [])
        .unwrap()
        .into_actions()
        .collect();
    assert!(
        locked_actions.is_empty(),
        "locked chip produced unexpected actions: {locked_actions:?}"
    );

    // Clicking removable shared tag's remove button proposes [LOCKED_KEY].
    let shared_sem = left.ui.tree.semantic_node(shared_remove).unwrap();
    assert!(!shared_sem.flags.contains(SemanticsFlags::DISABLED));
    assert!(shared_sem.actions.contains(SemanticsActions::ACTIVATE));
    click_center(&mut left, shared_remove);
    let actions: Vec<_> = left
        .ui
        .store
        .publish_frame(&mut left.ui.tree, [])
        .unwrap()
        .into_actions()
        .collect();
    let [
        UiAction::SetPath {
            phase: EditPhase::Begin,
            ..
        },
        commit @ UiAction::SetPath {
            phase: EditPhase::Commit,
            mode: EditMode::Absolute(UiValue::List(proposed)),
            ..
        },
    ] = actions.as_slice()
    else {
        panic!("expected single Begin+Commit removal proposal, got {actions:?}");
    };
    assert_eq!(proposed.as_ref(), &[UiValue::U64(LOCKED_KEY)]);
    let edit_key = left
        .ui
        .controls
        .edit_key_for_action(commit)
        .expect("removal edit key");
    {
        let doc_a = &mut docs.get_mut(&a).unwrap().tag_state;
        let idx = doc_a
            .selected
            .iter()
            .position(|t| t.key == SHARED_KEY)
            .unwrap();
        let removed = doc_a.selected.remove(idx);
        doc_a.history.push(RemovedTag {
            meta: removed,
            index: idx,
        });
        let (canonical, selected_path) = doc_a.push_left_to_store(&mut left.ui.store);
        let revision = left.ui.store.revision(selected_path).unwrap();
        assert!(left.ui.controls.acknowledge_write(
            &mut left.ui.tree,
            &mut left.ui.store,
            edit_key,
            WriteOutcome::Accepted {
                canonical,
                revision,
            },
        ));
    }
    left.flush();
    assert!(keyed_part(&left, tag_combo, "chip", SHARED_KEY).is_none());
    assert!(keyed_part(&left, tag_combo, "chip", LOCKED_KEY).is_some());
    // Doc B's shared RowKey tag state is untouched (still present and locked).
    assert_eq!(
        docs[&b].tag_state.selected,
        vec![TagMeta {
            key: SHARED_KEY,
            label: "Beta Tag (Doc B)",
            removable: false,
            reason: "Read-only on Doc B",
        }]
    );
    assert!(
        !docs
            .get_mut(&b)
            .unwrap()
            .tag_state
            .history
            .try_undo(|_| Ok::<_, ()>(()))
            .unwrap()
    );

    // Undo removal on doc A restores both tag and removable permission without touching doc B.
    {
        let doc_a = &mut docs.get_mut(&a).unwrap().tag_state;
        assert!(
            doc_a
                .history
                .try_undo(|items| {
                    for item in items.iter().rev() {
                        doc_a.selected.insert(item.index, item.meta.clone());
                    }
                    Ok::<_, ()>(())
                })
                .unwrap()
        );
        doc_a.push_left_to_store(&mut left.ui.store);
    }
    left.flush();
    let restored_chip = keyed_part(&left, tag_combo, "chip", SHARED_KEY).unwrap();
    let restored_remove = keyed_part(&left, tag_combo, "chip_remove", SHARED_KEY).unwrap();
    assert_eq!(
        left.ui.tree.text_content(restored_chip).unwrap().as_str(),
        "Alpha Tag (Doc A)"
    );
    let restored_sem = left.ui.tree.semantic_node(restored_remove).unwrap();
    assert!(!restored_sem.flags.contains(SemanticsFlags::DISABLED));
    assert!(restored_sem.actions.contains(SemanticsActions::ACTIVATE));
    assert!(
        left.ui
            .tree
            .semantic_node(keyed_part(&left, tag_combo, "chip_remove", LOCKED_KEY).unwrap())
            .unwrap()
            .flags
            .contains(SemanticsFlags::DISABLED)
    );
    assert!(!docs[&b].tag_state.selected[0].removable);
    assert_eq!(docs[&b].tag_state.selected[0].label, "Beta Tag (Doc B)");

    // --- Existing SelectionCore/EditHistory undo assertions ---
    assert!(
        !docs
            .get_mut(&right.target())
            .unwrap()
            .history
            .try_undo(|_| Ok::<_, ()>(()))
            .unwrap()
    );
    let Document { tags, history, .. } = docs.get_mut(&left.target()).unwrap();
    assert!(
        history
            .try_undo(|removed| {
                for tag in removed {
                    tags.add(tag, &first, &mut delta);
                }
                Ok::<_, ()>(())
            })
            .unwrap()
    );
    assert!(tags.contains(&11) && tags.contains(&12) && tags.contains(&21));
    left.show_tags(&docs, "1:3:0");
    right.show_tags(&docs, "2:0:0");

    // --- Scenario (4): Close AssetPicker overlay and reopen 35 ms into exit ---
    let _ = right.ui.controls.dispatch(
        &mut right.ui.tree,
        &mut right.ui.store,
        right.ui.root,
        InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
            repeat: false,
        },
        Default::default(),
    );
    let _ = right.ui.store.publish_frame(&mut right.ui.tree, []);
    right.step_ms(0);
    assert!(right.ui.tree.layers().contains(picker_panel));
    let old_opening = right.ui.tree.opening_id(picker_panel).unwrap();
    let _ = right.ui.store.set(picker_open_path, false.into());
    right.step_ms(0);
    assert!(
        right
            .ui
            .tree
            .pseudo_state(picker_panel)
            .contains(PseudoState::EXITING),
        "expected AssetPicker panel to enter exit animation"
    );
    // Step deterministically 35 ms into the 100 ms exit animation.
    right.step_ms(35);
    assert!(
        right
            .ui
            .tree
            .pseudo_state(picker_panel)
            .contains(PseudoState::EXITING),
        "panel should still be exiting at 35 ms / 100 ms"
    );
    assert!(right.ui.tree.layers().contains(picker_panel));
    assert!(right.ui.tree.has_active_animations());

    // Reopen at 35 ms: exit must reverse with a fresh OpeningId and no stale teardown.
    let _ = right.ui.store.set(picker_open_path, true.into());
    right.step_ms(0);
    let new_opening = right.ui.tree.opening_id(picker_panel).unwrap();
    assert_ne!(old_opening, new_opening);
    assert!(!right.ui.tree.close_presentation(old_opening));
    assert!(
        !right
            .ui
            .tree
            .pseudo_state(picker_panel)
            .contains(PseudoState::EXITING)
    );
    assert!(
        right_a11y.pull(&right.ui.tree).is_empty(),
        "35 ms reopen must not emit a duplicate announcement"
    );
    // Step past the original 100 ms exit deadline and the 120 ms enter duration.
    right.step_ms(80);
    assert_eq!(right.ui.tree.opening_id(picker_panel), Some(new_opening));
    assert!(right.ui.tree.layers().contains(picker_panel));
    assert!(
        right_a11y.pull(&right.ui.tree).is_empty(),
        "passing the old 100 ms exit deadline must not emit an announcement"
    );
    right.step_ms(80);
    assert_eq!(right.ui.tree.opening_id(picker_panel), Some(new_opening));
    assert!(right.ui.tree.layers().contains(picker_panel));
    assert!(
        right_a11y.pull(&right.ui.tree).is_empty(),
        "settling reopened enter animation must not emit an announcement"
    );
    // Doc B result still present after reopen.
    let mut reopened_text = String::new();
    collect_text(
        &right.ui.tree,
        picker
            .result_row(&right.ui.tree, AssetId(SHARED_KEY))
            .unwrap(),
        &mut reopened_text,
    );
    assert!(reopened_text.contains("DocB_BasaltMesh"));

    // No unexpected left-pane announcements after Scenario (1).
    let left_tail = left_a11y.pull(&left.ui.tree);
    assert!(
        left_tail.is_empty(),
        "unexpected left announcements: {left_tail:?}"
    );
    // Existing generic reopen_mid_exit assertion on left popup.
    reopen_mid_exit(
        &mut left.ui.tree,
        left.ui.root,
        left.mount.named_node("popup").unwrap(),
    );

    // --- Existing SharedReadStore / fallback waker / revision guard assertions ---
    let path = left.ui.store.path("caption");
    assert!(left.ui.store.set(path, "local A".into()));
    left.flush();
    let stale_pin = left.request();
    let local_inbox = left.wakes.clone();
    let remote_inbox = right.wakes.clone();
    let before = left.ui.wake_demand(left.clock.monotonic_ns).demand;
    assert!(publisher.set("caption", "remote B".into()));
    // Only effective changes schedule a pane.
    assert!(!left.ui.store.has_pending_fallback());
    assert!(right.ui.store.has_pending_fallback());
    assert_eq!(local_inbox.load(Ordering::Relaxed), 0);
    assert_eq!(left.ui.store.sync_fallback(), 0);
    assert_eq!(left.ui.wake_demand(left.clock.monotonic_ns).demand, before);
    assert!(!left.ui.store.has_pending_fallback());
    assert_eq!(remote_inbox.load(Ordering::Relaxed), 1);
    right.flush();
    assert!(left.deliver(&stale_pin, "new A"));
    left.flush();
    assert!(!right.deliver(&stale_follow, "late A"));
    assert!(!left.deliver(&stale_pin, "late A"));
    assert!(
        left.ui
            .store
            .edit_inspected_path_if_revision(path, stale_pin.revision, "late A".into())
            .is_err()
    );

    // --- Existing unmount/remount occupant identity + idle parking assertions ---
    let Pane {
        ui: mut left,
        mount: mut m,
        clock: mut left_clock,
        ..
    } = left;
    let Pane {
        ui: mut right,
        mount: mut other,
        clock: mut right_clock,
        ..
    } = right;
    // Focus the left editor about to be unmounted so unmount itself clears focus.
    assert!(left.tree.set_focus_in(left.root, old));
    assert_eq!(left.tree.focused(), Some(old));
    left.controls
        .unmount(&mut left.tree, &mut left.store, &mut m);
    assert!(!occupant.is_live_in(&left.tree));
    assert!(left.tree.focused().is_none());
    let mut m = left_module
        .mount(
            &mut left.tree,
            &mut left.store,
            "Main",
            MountOptions {
                track_changes: true,
                ..Default::default()
            },
        )
        .unwrap();
    left.root = m.root();
    left.controls
        .attach(&mut left.tree, &mut left.store, &m)
        .unwrap();
    assert!(left.tree.focused().is_none());
    assert!(!occupant.is_live_in(&left.tree));

    // Close right picker overlay and clear right focus after unmount checks so parking has no caret blink.
    right.tree.clear_focus_for_seat(SeatId::PRIMARY);
    let _ = right.store.set(picker_open_path, false.into());
    let mut right_text = TextLayoutCache::new();
    right_clock.step(&mut right, &mut other, 0, &mut right_text);
    right_clock.step(&mut right, &mut other, 120, &mut right_text);
    assert!(!right.tree.layers().contains(picker_panel));
    for (ui, mount, clock, expected) in [
        (&mut left, &mut m, &mut left_clock, "new A"),
        (&mut right, &mut other, &mut right_clock, "remote B"),
    ] {
        let mut text = TextLayoutCache::new();
        for _ in 0..10 {
            clock.step(ui, mount, 16, &mut text);
        }
        assert_eq!(
            ui.tree
                .text_content(mount.named_node("title").unwrap())
                .unwrap()
                .as_str(),
            expected
        );
        assert!(!ui.store.has_pending_publication(&ui.tree));
        assert_eq!(
            ui.wake_demand(clock.monotonic_ns).demand,
            WakeDemand::Parked
        );
        assert!(ui.tree.pending_actions().is_empty());
    }
    assert!(left.store.unset(path));
    assert_eq!(left.store.get(path).unwrap().as_str(), Some("remote B"));
    assert!(publisher.set("caption", "shared again".into()));
    assert_eq!(local_inbox.load(Ordering::Relaxed), 1);
    assert_eq!(remote_inbox.load(Ordering::Relaxed), 2);
    left.controls
        .flush(&mut left.tree, &mut left.store, &mut m)
        .unwrap();
    assert_eq!(
        left.tree
            .text_content(m.named_node("title").unwrap())
            .unwrap()
            .as_str(),
        "shared again"
    );
}
