use fret_base::{BaseRuntime, CONTROL_TAGS, ControlEvent, ControlId, ControlInput};
use fret_core::{
    ChangeSource, InputEvent, NodeId, SeatId, UiTree,
    layout::{LayoutPass, RootSizing, ViewportMetrics},
};
use fret_data::{
    DataStore, MountId, PathId, SandboxPolicy, UiValue,
    patch::{PatchImpactReport, ReloadDecision, ReloadResetReason, TagSpec},
    runtime::{BundleError, BundleMountOptions, EntryParameterError, FretBundle, MountedBundle},
};

pub(super) const ORIGINAL: &[u8] = include_bytes!("../fixtures/bundle_reload.fretb");
pub(super) const PAINT: &[u8] = include_bytes!("../fixtures/bundle_reload_paint.fretb");
pub(super) const STRUCTURE: &[u8] = include_bytes!("../fixtures/bundle_reload_structure.fretb");
pub(super) const REPARENT: &[u8] = include_bytes!("../fixtures/bundle_reload_reparent.fretb");
pub(super) const LAYER: &[u8] = include_bytes!("../fixtures/bundle_reload_layer.fretb");
pub(super) const CLOSED: &[u8] = include_bytes!("../fixtures/bundle_reload_layer_closed.fretb");

fn load(bytes: &[u8]) -> FretBundle {
    FretBundle::from_fretb(bytes, &Default::default()).unwrap()
}

struct Scene {
    tree: UiTree,
    store: DataStore,
    base: BaseRuntime,
    mount: MountedBundle,
    paths: [PathId; 2],
    toggle: NodeId,
    editor: NodeId,
    control: ControlId,
}

impl Scene {
    fn new(rows: usize, policy: Option<&SandboxPolicy>, namespace: Option<&MountId>) -> Self {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let paths = [store.path("rows"), store.path("draft")];
        assert!(
            store.set(
                paths[0],
                (0..rows as i64)
                    .map(UiValue::I64)
                    .collect::<Vec<_>>()
                    .into()
            )
        );
        assert!(store.set(paths[1], "Original".into()));
        let bundle = load(ORIGINAL);
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with_extern_paths(&paths)
                    .with(|options| {
                        options.capture_properties = true;
                        options.host_schema_hash = bundle.host_schema_hash();
                        options.sandbox = policy;
                        options.namespace = namespace;
                    }),
            )
            .unwrap();
        base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
        base.flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        let toggle = mount.named_node("toggle").unwrap();
        let editor = mount.named_node("editor").unwrap();
        let control = base.control(toggle).unwrap();
        Self {
            tree,
            store,
            base,
            mount,
            paths,
            toggle,
            editor,
            control,
        }
    }

    fn activate(&mut self) {
        let trigger = self.mount.named_node("trigger").unwrap();
        self.base
            .handle(
                &mut self.tree,
                &mut self.store,
                self.mount.root(),
                ControlInput {
                    target: trigger,
                    seat: SeatId::PRIMARY,
                    event: ControlEvent::Activate,
                    source: ChangeSource::Keyboard,
                },
            )
            .unwrap();
    }

    fn begin_draft(&mut self) {
        let root = self.mount.root();
        assert!(self.tree.set_focus_in(root, self.editor));
        let _ = self.tree.dispatch(
            root,
            InputEvent::TextCommit(" draft".into()),
            Default::default(),
        );
        assert_eq!(
            self.tree.text_edit(self.editor).unwrap().draft(),
            "Original draft"
        );
    }

    fn reload(
        &mut self,
        bytes: &[u8],
        policy: Option<&SandboxPolicy>,
        tags: &[TagSpec],
    ) -> Result<PatchImpactReport, BundleError> {
        self.base.reload_bundle(
            &mut self.tree,
            &mut self.store,
            &mut self.mount,
            &load(bytes),
            "Main",
            BundleMountOptions::default()
                .with_tags(tags)
                .with_extern_paths(&self.paths)
                .with(|options| {
                    options.capture_properties = true;
                    options.sandbox = policy;
                }),
        )
    }

    #[track_caller]
    fn assert_state(&self, image: &[u8], sample: &str) {
        assert_eq!(
            self.mount.bundle().header().content_blake3_128,
            load(image).header().content_blake3_128
        );
        assert_eq!(self.base.control(self.toggle), Some(self.control));
        assert_eq!(
            self.base.state(self.control).unwrap().accepted_value(),
            &UiValue::Bool(true)
        );
        assert_eq!(self.tree.focused(), Some(self.editor));
        assert_eq!(
            self.tree.text_edit(self.editor).unwrap().draft(),
            "Original draft"
        );
        assert_eq!(
            self.store.get(self.paths[1]),
            Some(&UiValue::from("Original"))
        );
        assert_eq!(
            self.tree
                .text_content(self.mount.named_node("sample").unwrap())
                .unwrap()
                .as_str(),
            sample
        );
    }
}

#[test]
fn rejected_entry_arguments_preserve_controls_focus_and_draft() {
    let mut scene = Scene::new(2, None, None);
    scene.activate();
    scene
        .base
        .flush_bundle(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    scene.begin_draft();
    let _ = scene.base.take_delta();
    let occupant = scene.tree.occupant_id(scene.editor).unwrap();
    let generation = scene.mount.structure_generation();
    let revision = scene.store.value_revision();

    let error = scene
        .base
        .reload_bundle(
            &mut scene.tree,
            &mut scene.store,
            &mut scene.mount,
            &load(PAINT),
            "Main",
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_extern_paths(&scene.paths)
                .with(|options| options.capture_properties = true)
                .with_parameters(&[("titel", "Inspector".into())]),
        )
        .unwrap_err();
    assert!(matches!(error, BundleError::EntryParameter {
        entry, parameter, issue: EntryParameterError::Unknown,
    } if entry == "Main" && parameter == "titel"));
    scene.assert_state(ORIGINAL, "true");
    assert!(occupant.is_live_in(&scene.tree));
    assert_eq!(scene.mount.structure_generation(), generation);
    assert_eq!(scene.store.value_revision(), revision);
    let delta = scene.base.take_delta();
    assert!(delta.ports.is_empty() && delta.parts.is_empty() && delta.cancelled.is_empty());
    scene.reload(PAINT, None, CONTROL_TAGS).unwrap();
    scene.assert_state(PAINT, "true");
}

#[test]
fn paint_and_structural_reload_preserve_live_controls_and_report_impact() {
    let mut scene = Scene::new(2, None, None);
    scene.activate();
    scene
        .base
        .flush_bundle(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    scene.begin_draft();
    let generation = scene.mount.structure_generation();
    let editor = scene.tree.occupant_id(scene.editor).unwrap();
    let toggle = scene.tree.occupant_id(scene.toggle).unwrap();
    let paint = scene.mount.named_node("paint").unwrap();
    let obsolete = scene.mount.named_node("obsolete").unwrap();

    let impact = scene.reload(PAINT, None, CONTROL_TAGS).unwrap();
    assert_eq!(scene.mount.structure_generation(), generation);
    assert_eq!(scene.tree.style(paint).unwrap().opacity, 0.75);
    assert!(impact.entering.is_empty());
    assert!(
        impact
            .survivors
            .iter()
            .all(|entry| entry.current == Some(entry.previous)
                && entry.decision == ReloadDecision::Preserve)
    );
    scene.assert_state(PAINT, "true");

    let impact = scene.reload(STRUCTURE, None, CONTROL_TAGS).unwrap();
    assert_eq!(scene.mount.structure_generation(), generation + 1);
    assert_eq!(
        scene
            .tree
            .children(scene.mount.named_node("expanded").unwrap())
            .len(),
        2
    );
    let ready = scene.mount.named_node("ready").unwrap();
    assert!(impact.entering.contains(&ready));
    assert_eq!(scene.tree.text_content(ready).unwrap().as_str(), "Ready");
    assert!(
        impact
            .survivors
            .iter()
            .any(|entry| entry.previous == obsolete
                && entry.current.is_none()
                && entry.decision == ReloadDecision::Remove)
    );
    let retained = impact
        .survivors
        .iter()
        .find(|entry| entry.previous == scene.editor)
        .unwrap();
    assert_eq!(retained.current, Some(scene.editor));
    assert_eq!(retained.resources.focus, ReloadDecision::Preserve);
    assert_eq!(retained.resources.editor, ReloadDecision::Preserve);
    assert!(editor.is_live_in(&scene.tree) && toggle.is_live_in(&scene.tree));
    scene.assert_state(STRUCTURE, "true");
}

#[test]
fn rejected_reloads_preserve_every_live_projection_and_can_be_retried() {
    let namespace = MountId("mod.bundle_reload".into());
    let mut policy = SandboxPolicy::for_mount(namespace.clone());
    policy.allow_read("rows");
    policy.allow_read("draft");
    policy.allow_write("draft");
    policy.limits.max_nodes = 16;
    let mut scene = Scene::new(32, Some(&policy), Some(&namespace));
    scene.activate();
    scene.begin_draft();
    scene.assert_state(ORIGINAL, "false");
    let _ = scene.base.take_delta();
    let generation = scene.mount.structure_generation();
    let nodes: Vec<_> = scene
        .mount
        .live_nodes()
        .map(|node| scene.tree.occupant_id(node).unwrap())
        .collect();
    let revision = scene.store.value_revision();
    let rows = scene.store.get(scene.paths[0]).unwrap().clone();
    let mut impossible = policy.clone();
    impossible.limits.max_nodes = 1;
    let conflict = [TagSpec::new("toggle", &[])];
    let mut corrupt = PAINT.to_vec();
    corrupt[0] ^= 1;
    assert!(FretBundle::from_fretb(&corrupt, &Default::default()).is_err());

    for (image, policy, tags, message) in [
        (LAYER, None, CONTROL_TAGS, "host binding hash"),
        (
            PAINT,
            None,
            conflict.as_slice(),
            "conflicting built-in control descriptor",
        ),
        (
            PAINT,
            Some(&impossible),
            CONTROL_TAGS,
            "Nodes limit of 1 exceeded",
        ),
        (STRUCTURE, None, CONTROL_TAGS, "Nodes limit of 16 exceeded"),
        (STRUCTURE, None, CONTROL_TAGS, "Nodes limit of 16 exceeded"),
    ] {
        let error = scene.reload(image, policy, tags).unwrap_err();
        assert!(
            error
                .to_string()
                .to_lowercase()
                .contains(&message.to_lowercase()),
            "{error}"
        );
        scene.assert_state(ORIGINAL, "false");
        assert_eq!(scene.mount.structure_generation(), generation);
        assert_eq!(scene.store.value_revision(), revision);
        assert_eq!(scene.store.get(scene.paths[0]), Some(&rows));
        assert_eq!(scene.mount.live_nodes().count(), nodes.len());
        assert!(
            nodes
                .iter()
                .all(|occupant| occupant.is_live_in(&scene.tree))
        );
        let delta = scene.base.take_delta();
        assert!(delta.ports.is_empty() && delta.parts.is_empty() && delta.cancelled.is_empty());
        assert_eq!(delta.part_nodes_visited, 0);
    }

    assert!(
        scene
            .store
            .set(scene.paths[0], vec![UiValue::I64(1)].into())
    );
    let mut tighter = policy.clone();
    tighter.limits.max_depth -= 1;
    tighter.limits.max_nodes *= 2;
    for (image, policy) in [
        (STRUCTURE, Some(&tighter)),
        (PAINT, None),
        (STRUCTURE, None),
    ] {
        scene.reload(image, policy, CONTROL_TAGS).unwrap();
        scene.assert_state(image, "true");
        let limits = scene.mount.sandbox_policy().unwrap().limits;
        assert_eq!(limits.max_depth, tighter.limits.max_depth);
        assert_eq!(limits.max_nodes, 16);
    }
}

#[test]
fn mod_ownership_conflict_rejects_reparenting_before_any_live_changes() {
    let mut scene = Scene::new(2, None, None);
    scene.activate();
    scene
        .base
        .flush_bundle(&mut scene.tree, &mut scene.store, &mut scene.mount)
        .unwrap();
    scene.begin_draft();
    let _ = scene.base.take_delta();
    let paint = scene.mount.named_node("paint").unwrap();
    let obsolete = scene.mount.named_node("obsolete").unwrap();
    let first = scene.tree.register_mod_runtime(Default::default());
    let second = scene.tree.register_mod_runtime(Default::default());
    assert!(scene.tree.mount_mod_runtime(first, paint));
    assert!(scene.tree.mount_mod_runtime(second, obsolete));
    let nodes: Vec<_> = std::iter::once(scene.mount.root())
        .chain(scene.mount.live_nodes())
        .map(|node| {
            (
                scene.tree.occupant_id(node).unwrap(),
                scene.tree.children(node).to_vec(),
            )
        })
        .collect();
    let generation = scene.mount.structure_generation();
    let revision = scene.store.value_revision();
    let rows = scene.store.get(scene.paths[0]).unwrap().clone();

    let error = scene.reload(REPARENT, None, CONTROL_TAGS).unwrap_err();
    assert!(error.to_string().contains("Mod"), "{error}");
    scene.assert_state(ORIGINAL, "true");
    assert_eq!(scene.mount.structure_generation(), generation);
    assert_eq!(scene.store.value_revision(), revision);
    assert_eq!(scene.store.get(scene.paths[0]), Some(&rows));
    for (occupant, children) in nodes {
        assert!(occupant.is_live_in(&scene.tree));
        assert_eq!(scene.tree.children(occupant.node), children);
    }
    let delta = scene.base.take_delta();
    assert!(delta.ports.is_empty() && delta.parts.is_empty() && delta.cancelled.is_empty());
    scene.reload(PAINT, None, CONTROL_TAGS).unwrap();
    scene.assert_state(PAINT, "true");
}

#[test]
fn reload_preserves_the_closing_layer_snapshot_and_restores_focus() {
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let open = store.path("open");
    assert!(store.set(open, true.into()));
    let extern_paths = &[open];
    let options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with_extern_paths(extern_paths)
        .with(|options| options.capture_properties = true);
    let mut mount = load(LAYER)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let root = mount.root();
    let trigger = mount.named_node("trigger").unwrap();
    let panel = mount.named_node("panel").unwrap();
    let caption = mount.named_node("caption").unwrap();
    let inside = mount.named_node("inside").unwrap();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([240.0, 160.0])).for_root(root, RootSizing::Surface),
    );
    assert!(tree.set_focus_in(root, trigger));
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let opening = tree.opening_id(panel).unwrap();
    tree.set_exit_transition(panel, true);
    assert!(tree.set_focus_in(root, inside));

    let impact = base
        .reload_bundle(
            &mut tree,
            &mut store,
            &mut mount,
            &load(CLOSED),
            "Main",
            options,
        )
        .unwrap();
    assert!(tree.is_exiting_snapshot(panel));
    assert_eq!(tree.retained_opening_id(panel), Some(opening));
    assert!(tree.opening_id(panel).is_none());
    assert_eq!(tree.text_content(caption).unwrap().as_str(), "Open");
    assert_eq!(tree.focused(), Some(trigger));
    let inside = impact
        .survivors
        .iter()
        .find(|survivor| survivor.previous == inside)
        .unwrap();
    assert_eq!(inside.current, Some(inside.previous));
    assert_eq!(
        inside.resources.focus,
        ReloadDecision::Reset(ReloadResetReason::RouteChanged)
    );
}

#[test]
fn reload_can_attach_an_unattached_bundle_with_settled_outputs() {
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let rows = store.path("rows");
    let draft = store.path("draft");
    assert!(store.set(rows, vec![UiValue::I64(1)].into()));
    assert!(store.set(draft, "Original".into()));
    let extern_paths = &[rows, draft];
    let options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with_extern_paths(extern_paths);
    let mut mount = load(ORIGINAL)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    base.reload_bundle(
        &mut tree,
        &mut store,
        &mut mount,
        &load(STRUCTURE),
        "Main",
        options,
    )
    .unwrap();
    let toggle = base.control(mount.named_node("toggle").unwrap()).unwrap();
    let fresh = base.control(mount.named_node("fresh").unwrap()).unwrap();
    assert_eq!(
        base.state(toggle).unwrap().accepted_value(),
        &UiValue::Bool(false)
    );
    assert_eq!(
        base.state(fresh).unwrap().accepted_value(),
        &UiValue::Bool(true)
    );
    assert!(mount.named_node("ready").is_some());
    assert!(mount.named_node("expanded").is_none());
}

#[test]
fn shared_inputs_reconcile_direct_and_controller_bundle_structure() {
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern readonly opened: Bool?
export component Main() { col { if opened ?? false { text &label("visible") } } }"#,
    )
    .unwrap();
    for controllers in [false, true] {
        let shared = fret_data::SharedReadStore::new();
        assert!(shared.set("opened", false.into()));
        let mut store = DataStore::with_fallback(&shared);
        let open = store.path("opened");
        let mut tree = UiTree::new();
        let mut base = BaseRuntime::default();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with_extern_paths(&[open]),
            )
            .unwrap();
        if controllers {
            base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
        }
        assert!(mount.named_node("label").is_none());
        for visible in [true, false] {
            if visible {
                assert!(shared.set("opened", true.into()));
            } else {
                assert!(shared.remove("opened"));
            }
            if controllers {
                base.flush_bundle(&mut tree, &mut store, &mut mount)
                    .unwrap();
            } else {
                mount.flush(&mut tree, &mut store).unwrap();
            }
            assert_eq!(mount.named_node("label").is_some(), visible);
            assert_eq!(
                store.get(open),
                Some(if visible {
                    &UiValue::Bool(true)
                } else {
                    &UiValue::Null
                })
            );
        }
    }
}

#[test]
fn cold_and_reloaded_controls_project_the_same_parts_values_and_outputs() {
    let target = load(STRUCTURE);
    let empty = FretBundle::compile_single_module(
        "@fret(1)\nextern readonly rows: List<Int>\nextern draft: String\nexport component Main() {}",
    ).unwrap();
    let original = load(ORIGINAL);
    let sample = |prior: Option<&FretBundle>| {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let paths = [store.path("rows"), store.path("draft")];
        assert!(store.set(paths[0], vec![UiValue::I64(1), UiValue::I64(2)].into()));
        assert!(store.set(paths[1], "Title".into()));
        let options = BundleMountOptions::default()
            .with_tags(CONTROL_TAGS)
            .with_extern_paths(&paths);
        let mut mount = prior
            .unwrap_or(&target)
            .mount("Main", &mut tree, &mut store, options)
            .unwrap();
        base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
        if prior.is_some() {
            base.reload_bundle(&mut tree, &mut store, &mut mount, &target, "Main", options)
                .unwrap();
        }
        let trigger = mount.named_node("trigger").unwrap();
        [false, true].map(|activate| {
            if activate {
                base.handle(
                    &mut tree,
                    &mut store,
                    mount.root(),
                    ControlInput {
                        target: trigger,
                        seat: SeatId::PRIMARY,
                        event: ControlEvent::Activate,
                        source: ChangeSource::Keyboard,
                    },
                )
                .unwrap();
            }
            base.flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap();
            assert!(mount.named_node("ready").is_some());
            assert_eq!(mount.named_node("expanded").is_some(), activate);
            ["toggle", "fresh"].map(|name| {
                let root = mount.named_node(name).unwrap();
                let state = base.state(base.control(root).unwrap()).unwrap();
                assert_eq!(
                    state.accepted_value(),
                    &UiValue::Bool(name == "fresh" || activate)
                );
                let part = tree.children(root)[0];
                assert_eq!(mount.part(part), Some("trigger"));
                (
                    state.port().mode(),
                    state.accepted_value().clone(),
                    state.draft_phase(),
                    tree.pseudo_state(part),
                    tree.semantic_node(part),
                )
            })
        })
    };
    let cold = sample(None);
    assert_eq!(cold, sample(Some(&original)));
    assert_eq!(cold, sample(Some(&empty)));
}

#[test]
fn controlled_slider_receipts_and_mode_switches_retire_only_the_matching_draft() {
    use fret_base::{DraftPhase, PortDelta, PortMode, ValuePort, WriteOutcome, WriteRejection};
    use fret_core::{EditPhase, UiAction};
    let compile = |port: &str, handler: &str| {
        FretBundle::compile_single_module_with_tags(
            &format!(
                r#"@fret(1)
extern reading: Number
action request(Number) = "request"
component Dial() wraps headless::Slider {{
    event change(Number)
    slider(key: "dial", {port}, min: 0, max: 100, step: 5) {{
        row(w: 240px, h: 24px) @wire(headless::Slider::Track) as export part track {{
            row(key: "peg", w: 12px, h: 18px) @wire(headless::Slider::Thumb) as export part thumb
        }}
    }}
}}
export component Main() {{
    state expanded: Bool = false
    Dial &dial {{ {handler} }}
    if expanded {{ row &extra }}
}}
"#
            ),
            CONTROL_TAGS,
        )
        .unwrap()
    };
    let controlled = compile("value: reading", "on change(value) => emit request(value)");
    let readonly = compile("value: reading", "");
    let local = compile("default_value: 10", "");
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let paths = [store.path("reading")];
    assert!(store.set(paths[0], UiValue::F64(20.0)));
    let options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with_extern_paths(&paths)
        .with_actions(&["request"])
        .with(|o| o.capture_properties = true);
    let mut mount = controlled
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    let root = mount.root();
    let target = tree.find_by_key(root, "peg").unwrap();
    let id = base
        .control(tree.find_by_key(root, "dial").unwrap())
        .unwrap();
    let send = |base: &mut BaseRuntime, tree: &mut UiTree, store: &mut DataStore, event| {
        base.handle(
            tree,
            store,
            root,
            ControlInput {
                target,
                seat: SeatId::PRIMARY,
                source: ChangeSource::Keyboard,
                event,
            },
        )
    };
    let commit = |base: &mut BaseRuntime,
                  tree: &mut UiTree,
                  store: &mut DataStore,
                  mount: &mut MountedBundle,
                  value| {
        let proposal = UiValue::F64(value);
        let key = send(base, tree, store, ControlEvent::Commit(proposal.clone())).unwrap();
        let batch = store.publish_frame(tree, [mount]).unwrap();
        let commits: Vec<_> = batch
            .actions
            .iter()
            .filter(|item| item.edit_phase() == Some(EditPhase::Commit))
            .collect();
        let [request] = commits.as_slice() else {
            panic!("{:?}", batch.actions)
        };
        assert_eq!(base.edit_key_for_action(&request.action), Some(key));
        assert!(
            matches!(&request.action, UiAction::Trigger {payload: Some(v), ..} if v == &proposal)
        );
        assert_eq!(base.state(id).unwrap().draft_value(), Some(&proposal));
        key
    };
    let _ = base.take_delta();
    assert!(matches!(
        base.state(id).unwrap().port(),
        ValuePort::AuthoredControlled { .. }
    ));
    let first = commit(&mut base, &mut tree, &mut store, &mut mount, 40.0);
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(20.0)
    );
    assert!(store.set(paths[0], UiValue::F64(40.0)));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(base.state(id).unwrap().edit_key(), None);
    assert_eq!(base.state(id).unwrap().draft_value(), None);
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(40.0)
    );
    assert!(matches!(
        base.take_delta().ports.as_slice(),
        [PortDelta::ValueChanged {
            current: UiValue::F64(40.0),
            ..
        }]
    ));

    let second = commit(&mut base, &mut tree, &mut store, &mut mount, 60.0);
    // A structural refresh can renew the handler without replacing the program.
    let revision = mount.controller_revision();
    let expanded = mount.state_path(None, "expanded").unwrap();
    assert!(store.set(expanded, true.into()));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert!(mount.named_node("extra").is_some());
    assert!(mount.matches_controller_revision(&revision));
    assert_eq!(base.state(id).unwrap().edit_key(), Some(second));
    let override_value = WriteOutcome::Accepted {
        canonical: UiValue::F64(55.0),
        revision: 10,
    };
    assert!(!base.acknowledge_write(&mut tree, &mut store, first, override_value.clone()));
    assert_eq!(base.state(id).unwrap().edit_key(), Some(second));
    assert!(base.acknowledge_write(&mut tree, &mut store, second, override_value));
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(55.0)
    );
    assert_eq!(base.state(id).unwrap().draft_value(), None);
    let rejected = commit(&mut base, &mut tree, &mut store, &mut mount, 70.0);
    let rejection = || {
        WriteOutcome::Rejected(WriteRejection {
            code: "busy".into(),
            message: "Try again".into(),
        })
    };
    assert!(base.acknowledge_write(&mut tree, &mut store, rejected, rejection()));
    let reopened = base.state(id).unwrap().edit_key().unwrap();
    assert_ne!(reopened, rejected);
    assert_eq!(
        base.state(id).unwrap().draft_phase(),
        Some(DraftPhase::Editing)
    );
    assert_eq!(
        base.state(id).unwrap().draft_value(),
        Some(&UiValue::F64(70.0))
    );
    assert!(!base.acknowledge_write(&mut tree, &mut store, rejected, rejection()));
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(55.0)
    );
    let retry = commit(&mut base, &mut tree, &mut store, &mut mount, 70.0);
    assert_eq!(reopened, retry);
    assert!(base.acknowledge_write(
        &mut tree,
        &mut store,
        retry,
        WriteOutcome::Accepted {
            canonical: UiValue::F64(70.0),
            revision: 11
        }
    ));
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(70.0)
    );

    let draft = send(
        &mut base,
        &mut tree,
        &mut store,
        ControlEvent::Preview(UiValue::F64(80.0)),
    )
    .unwrap();
    assert_eq!(
        base.state(id).unwrap().draft_phase(),
        Some(DraftPhase::Editing)
    );
    let _ = base.take_delta();
    base.reload_bundle(
        &mut tree, &mut store, &mut mount, &readonly, "Main", options,
    )
    .unwrap();
    assert!(base.take_delta().cancelled.contains(&draft));
    assert!(matches!(
        base.state(id).unwrap().port(),
        ValuePort::Controlled { .. }
    ));
    assert_eq!(base.state(id).unwrap().draft_value(), None);
    assert!(!base.acknowledge_write(&mut tree, &mut store, draft, rejection()));
    assert!(
        send(
            &mut base,
            &mut tree,
            &mut store,
            ControlEvent::Commit(UiValue::F64(85.0))
        )
        .is_none()
    );
    assert_eq!(base.state(id).unwrap().edit_key(), None);
    assert!(store.set(paths[0], UiValue::F64(25.0)));
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(25.0)
    );
    base.reload_bundle(&mut tree, &mut store, &mut mount, &local, "Main", options)
        .unwrap();
    assert_eq!(base.state(id).unwrap().port().mode(), PortMode::Local);
    assert!(
        send(
            &mut base,
            &mut tree,
            &mut store,
            ControlEvent::Commit(UiValue::F64(30.0))
        )
        .is_some()
    );
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(30.0)
    );
    base.reload_bundle(
        &mut tree,
        &mut store,
        &mut mount,
        &controlled,
        "Main",
        options,
    )
    .unwrap();
    assert_eq!(
        base.state(id).unwrap().accepted_value(),
        &UiValue::F64(25.0)
    );
    assert!(matches!(
        base.state(id).unwrap().port(),
        ValuePort::AuthoredControlled { .. }
    ));
}

#[test]
fn tracked_attachment_requires_binary_property_capture() {
    let bundle = FretBundle::compile_single_module_with_tags(
        r#"@fret(1)
extern readonly locked: Bool
export component Main() { toggle &switch(disabled: locked) { frame @wire(headless::Toggle::Trigger) as part trigger } }"#,
        CONTROL_TAGS,
    ).unwrap();
    for capture in [false, true] {
        let (mut tree, mut store, mut base) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let locked = store.path("locked");
        assert!(store.set(locked, false.into()));
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default()
                    .with_tags(CONTROL_TAGS)
                    .with_extern_paths(&[locked])
                    .with(|options| options.capture_properties = capture),
            )
            .unwrap();
        let switch = mount.named_node("switch").unwrap();
        assert_eq!(mount.tracks_changes(&store), capture);
        assert_eq!(base.attach(&mut tree, &mut store, &mount).is_ok(), capture);
        assert_eq!(base.control(switch).is_some(), capture);
        assert!(mount.take_delta(&mut store).spawned.contains(&switch));
        if capture {
            assert!(store.set(locked, true.into()));
            mount.flush(&mut tree, &mut store).unwrap();
            assert!(mount.take_delta(&mut store).props_changed.contains(&switch));
        }
    }
}

#[test]
fn reload_refreshes_open_portal_placement_before_the_next_frame() {
    let source = r#"@fret(1)
export component Main() {
    stack(w: 480dp, h: 360dp) {
        frame &plane(w: 480dp, h: 360dp) @portal_host(space: .local, clip: .surface, modal: .surface)
        popover(open: true) {
            button &trigger(w: 60dp, h: 26dp) @wire(headless::Popover::Trigger) as export part trigger
            row &panel(w: 104dp, h: 36dp) @wire(headless::Popover::Content) as export part content
                @portal(to: &plane) @anchor_to(&trigger, placement: .bottom_start, collision: .shift, gap: 8dp)
        }
    }
}"#;
    let compile =
        |source| FretBundle::compile_single_module_with_tags(source, CONTROL_TAGS).unwrap();
    let (mut tree, mut store, mut base) = (UiTree::new(), DataStore::new(), BaseRuntime::default());
    let options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with(|o| o.capture_properties = true);
    let mut mount = compile(source)
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let panel = mount.named_node("panel").unwrap();
    let root = mount.root();
    let layout = || {
        LayoutPass::new(ViewportMetrics::new([480.0, 360.0])).for_root(root, RootSizing::Surface)
    };
    tree.layout(layout());
    base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
    base.flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    tree.layout(layout());
    base.sync_overlay_layout(&mut tree, root);
    tree.layout(layout());
    let opening = tree.opening_id(panel).unwrap();
    let top = tree.layer_placement(panel).unwrap().bounds.y;
    let replacement = compile(&source.replace("gap: 8dp", "gap: 28dp"));
    base.reload_bundle(
        &mut tree,
        &mut store,
        &mut mount,
        &replacement,
        "Main",
        options,
    )
    .unwrap();
    assert_eq!(tree.opening_id(panel), Some(opening));
    tree.layout(layout());
    assert_eq!(tree.layer_placement(panel).unwrap().bounds.y, top + 20.0);
}

fn bounded_sibling(
    tree: &mut UiTree,
    store: &mut DataStore,
    controls: &mut BaseRuntime,
) -> (MountedBundle, PathId) {
    let rows = store.path("items");
    assert!(store.set(rows, vec![UiValue::I64(1)].into()));
    let sibling = controls
        .mount(
            tree,
            store,
            fret_data::parse_blueprint(
                r#"@fret(1)
extern readonly items: List<Int>
export component Main() {
    toggle &live { row @wire(headless::Toggle::Trigger) as part trigger }
    col {
        for group in [0] key group {
            for item in items key item @bounded(max: 1) { frame() }
        }
    }
}"#,
            )
            .unwrap(),
            "Main",
            Default::default(),
        )
        .unwrap();
    (sibling, rows)
}

#[test]
fn retired_bundle_keeps_final_removals_until_the_next_successful_flush() {
    let Scene {
        mut tree,
        mut store,
        mut base,
        mut mount,
        toggle,
        control,
        ..
    } = Scene::new(1, None, None);
    let (mut sibling, rows) = bounded_sibling(&mut tree, &mut store, &mut base);
    assert!(tree.remove_subtree(mount.root()));
    assert!(store.set(rows, vec![UiValue::I64(1), UiValue::I64(2)].into()));
    let mut text = fret_core::text::TextLayoutCache::new();
    let mut paint_cache = Default::default();
    let mut draw_list = fret_render::DrawList::new();
    let mut surface = fret_base::UiSurfaceRuntime::new(
        fret_data::frame::SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        &mut base,
    );
    let error = surface
        .flush_with_mount_deltas([&mut mount, &mut sibling], |_, _, _, _| {
            panic!("rejected batch delivered a delta")
        })
        .unwrap_err();
    assert!(error.to_string().contains("@bounded maximum"), "{error}");
    assert!(surface.controls.state(control).is_none());
    assert!(surface.frame.store.set(rows, vec![UiValue::I64(1)].into()));
    let retired = mount.root_instance();
    let mut deliveries = 0;
    surface
        .flush_with_mount_deltas([&mut mount, &mut sibling], |_, _, owner, delta| {
            if owner.root_instance() == retired {
                assert!(delta.removed.contains(&toggle));
                deliveries += 1;
            }
        })
        .unwrap();
    assert_eq!(deliveries, 1);
    assert!(mount.take_delta(surface.frame.store).removed.is_empty());
}

#[test]
fn rejected_flush_retires_the_additional_controllers_in_their_own_runtime() {
    let Scene {
        mut tree,
        mut store,
        base: mut additional,
        mut mount,
        toggle,
        control,
        ..
    } = Scene::new(1, None, None);
    let mut primary = BaseRuntime::default();
    let (mut sibling, rows) = bounded_sibling(&mut tree, &mut store, &mut primary);
    let live = sibling.named_node("live").unwrap();
    let primary_control = primary.control(live).unwrap();
    assert!(tree.remove_subtree(mount.root()));
    assert!(store.set(rows, vec![UiValue::I64(1), UiValue::I64(2)].into()));
    let error = fret_base::UiSurfaceRuntime::new(
        fret_data::frame::SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut fret_core::text::TextLayoutCache::new(),
            paint_cache: &mut Default::default(),
            draw_list: &mut fret_render::DrawList::new(),
        },
        &mut primary,
    )
    .flush_with_controller_mount([&mut sibling], (&mut mount, &mut additional))
    .unwrap_err();
    assert!(error.to_string().contains("@bounded maximum"), "{error}");
    assert!(additional.control(toggle).is_none());
    assert!(additional.state(control).is_none());
    assert_eq!(primary.control(live), Some(primary_control));
    assert!(mount.take_delta(&mut store).removed.contains(&toggle));
}
