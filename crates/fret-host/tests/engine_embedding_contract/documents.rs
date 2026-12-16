use super::*;
use fret_core::{
    CollectionTopology, ItemEligibility, PseudoState, SelectionCore, SelectionDelta, WakeDemand,
    behaviors::{Animation, KeyframeTrack, MotionProperty, SelectionMode},
};
use fret_data::SharedReadStore;
use fret_inspector::{DocumentId, InspectorController, TargetId, TargetRef};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

#[test]
fn rejected_save_keeps_confirmation_until_host_writeback() {
    use fret_host::{HostApp, HostWindowId, SurfaceId};
    struct SaveHost {
        mount: MountedBlueprint,
        action: ActionId,
        history: EditHistory<&'static str>,
        request: Option<fret_core::behaviors::SaveTicket>,
    }
    impl HostApp for SaveHost {
        fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
            std::iter::once(&mut self.mount)
        }
        fn unhandled_action(&mut self, id: SurfaceId, event: UiAction) {
            assert_eq!(id, SurfaceId::ROOT);
            if let UiAction::Trigger { action, .. } = event {
                assert_eq!(action, self.action);
                assert!(self.request.is_none());
                self.request = Some(self.history.begin_save().unwrap());
            }
        }
    }
    fn activate(ui: &mut HostedSurface, host: &mut SaveHost) -> fret_core::behaviors::SaveTicket {
        let event = InputEvent::Confirm {
            seat: SeatId::PRIMARY,
            device: ActiveInputDevice::Gamepad,
        };
        let mut response = ui.controls.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event.clone(),
            Default::default(),
            (None, None),
        );
        assert!(response.consumed);
        ui.settle_input_with_app(
            host,
            &mut Default::default(),
            (HostWindowId::PRIMARY, SurfaceId::ROOT),
            Some(&event),
            &mut response,
            &mut TextLayoutCache::new(),
        );
        host.request.take().expect("host received save action")
    }
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let open = store.path("confirming");
    assert!(store.set(open, true.into()));
    let mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            r#"@fret(1)
extern confirming: Bool
action save_document() = "document.save"
export component Main() {
    if confirming { frame &dialog { button &save { on click => emit save_document() } } }
}"#,
        )
        .unwrap(),
        "Main",
        None,
    )
    .unwrap();
    let dialog = mount.named_node("dialog").unwrap();
    let opening = tree
        .open_presentation(OpenPresentation::surface(
            mount.root(),
            Layer::new(dialog, LayerKind::Modal),
        ))
        .unwrap();
    let save = mount.named_node("save").unwrap();
    let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
    let mut host = SaveHost {
        action: ui.store.action_interner().lookup("document.save").unwrap(),
        mount,
        history: EditHistory::default(),
        request: None,
    };
    host.history.push("edit");
    assert!(ui.tree.set_focus_in(ui.root, save));
    let rejected = activate(&mut ui, &mut host);
    assert!(host.history.fail_save(rejected));
    host.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert!(host.history.is_dirty() && !host.history.has_in_flight_save());
    assert_eq!(ui.tree.opening_id(dialog), Some(opening));
    assert_eq!(ui.tree.focused(), Some(save));
    assert_eq!(ui.store.get(open), Some(&true.into()));
    let retry = activate(&mut ui, &mut host);
    assert!(!host.history.complete_save(rejected));
    assert!(host.history.complete_save(retry));
    assert_eq!(ui.tree.opening_id(dialog), Some(opening));
    assert!(ui.store.set(open, false.into()));
    host.mount.flush(&mut ui.tree, &mut ui.store).unwrap();
    assert!(!ui.tree.layers().contains(dialog));
    assert!(!host.history.is_dirty() && !host.history.has_in_flight_save());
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
}

impl Default for Document {
    fn default() -> Self {
        Self {
            tags: SelectionCore::new(SelectionMode::Multiple),
            history: EditHistory::default(),
        }
    }
}

type Documents = std::collections::BTreeMap<TargetRef, Document>;

struct CaptionRequest {
    target: TargetRef,
    revision: u64,
}

struct Pane {
    controller: InspectorController,
    ui: HostedSurface,
    mount: MountedBlueprint,
    wakes: Arc<AtomicUsize>,
}

impl Pane {
    fn target(&self) -> TargetRef {
        self.controller.targets()[0]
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
        self.mount
            .flush(&mut self.ui.tree, &mut self.ui.store)
            .unwrap();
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

#[test]
fn t09_pinned_and_following_inspectors_reject_stale_work_and_park() {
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
    let module = compile(
        r#"@fret(1)
extern caption: String
extern summary: String
export component Main() { text_input &search(value: ""); text &title(caption); text &tags(summary); frame &popup }"#,
    );
    let pane = |controller| {
        let mut store = DataStore::with_fallback(&publisher);
        let mut tree = UiTree::new();
        let mount = module
            .mount(&mut tree, &mut store, "Main", Default::default())
            .unwrap();
        let mut ui = HostedSurface::new(tree, store, Default::default(), mount.root());
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = wakes.clone();
        ui.store.set_fallback_waker(move || {
            count.fetch_add(1, Ordering::Relaxed);
        });
        Pane {
            controller,
            ui,
            mount,
            wakes,
        }
    };
    let mut left = pane(pinned);
    let mut right = pane(following);
    let mut docs = Documents::from([(a, Document::default()), (b, Document::default())]);
    let old = left.mount.named_node("search").unwrap();
    let occupant = left.ui.tree.occupant_id(old).unwrap();
    preedit(&mut left.ui.tree, left.ui.root, old);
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
    let Document { tags, history } = docs.get_mut(&left.target()).unwrap();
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
    let stale_follow = right.request();
    left.controller.set_selection(b.document, [b.target]);
    right.controller.set_selection(b.document, [b.target]);
    assert_eq!(left.controller.targets(), [a]);
    assert_eq!(right.controller.targets(), [b]);
    assert!(!right.deliver(&stale_follow, "late A"));
    right.show_tags(&docs, "2:0:0");
    assert!(
        !docs
            .get_mut(&right.target())
            .unwrap()
            .history
            .try_undo(|_| Ok::<_, ()>(()))
            .unwrap()
    );
    let Document { tags, history } = docs.get_mut(&left.target()).unwrap();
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
    reopen_mid_exit(
        &mut left.ui.tree,
        left.ui.root,
        left.mount.named_node("popup").unwrap(),
    );
    let path = left.ui.store.path("caption");
    assert!(left.ui.store.set(path, "local A".into()));
    left.mount
        .flush(&mut left.ui.tree, &mut left.ui.store)
        .unwrap();
    let stale_pin = left.request();
    let local_inbox = left.wakes.clone();
    let remote_inbox = right.wakes.clone();
    let before = left.ui.wake_demand(0).demand;
    assert!(publisher.set("caption", "remote B".into()));
    // Only effective changes schedule a pane.
    assert!(!left.ui.store.has_pending_fallback());
    assert!(right.ui.store.has_pending_fallback());
    assert_eq!(local_inbox.load(Ordering::Relaxed), 0);
    assert_eq!(left.ui.store.sync_fallback(), 0);
    assert_eq!(left.ui.wake_demand(0).demand, before);
    assert!(!left.ui.store.has_pending_fallback());
    assert_eq!(remote_inbox.load(Ordering::Relaxed), 1);
    right
        .mount
        .flush(&mut right.ui.tree, &mut right.ui.store)
        .unwrap();
    assert!(left.deliver(&stale_pin, "new A"));
    left.mount
        .flush(&mut left.ui.tree, &mut left.ui.store)
        .unwrap();
    assert!(!right.deliver(&stale_follow, "late A"));
    assert!(!left.deliver(&stale_pin, "late A"));
    assert!(
        left.ui
            .store
            .edit_inspected_path_if_revision(path, stale_pin.revision, "late A".into())
            .is_err()
    );
    let Pane {
        ui: mut left,
        mount: mut m,
        ..
    } = left;
    let Pane {
        ui: mut right,
        mount: mut other,
        ..
    } = right;
    m.unmount(&mut left.tree, &mut left.store);
    assert!(!occupant.is_live_in(&left.tree));
    let mut m = module
        .mount(&mut left.tree, &mut left.store, "Main", Default::default())
        .unwrap();
    left.root = m.root();
    assert!(left.tree.focused().is_none());
    assert!(!occupant.is_live_in(&left.tree));
    for (ui, mount, expected) in [
        (&mut left, &mut m, "new A"),
        (&mut right, &mut other, "remote B"),
    ] {
        let mut text = TextLayoutCache::new();
        for _ in 0..3 {
            ui.step(
                fret_data::frame::SurfaceFrameInput::new(
                    ui.root,
                    fret_core::layout::ViewportMetrics::new([320., 240.]),
                    1.,
                    0.,
                ),
                &mut text,
                [&mut *mount],
            )
            .unwrap();
        }
        assert_eq!(
            ui.tree
                .text_content(mount.named_node("title").unwrap())
                .unwrap()
                .as_str(),
            expected
        );
        assert!(!ui.store.has_pending_publication(&ui.tree));
        assert_eq!(ui.wake_demand(0).demand, WakeDemand::Parked);
        assert!(ui.tree.pending_actions().is_empty());
    }
    assert!(left.store.unset(path));
    assert_eq!(left.store.get(path).unwrap().as_str(), Some("remote B"));
    assert!(publisher.set("caption", "shared again".into()));
    assert_eq!(local_inbox.load(Ordering::Relaxed), 1);
    assert_eq!(remote_inbox.load(Ordering::Relaxed), 2);
    m.flush(&mut left.tree, &mut left.store).unwrap();
    assert_eq!(
        left.tree
            .text_content(m.named_node("title").unwrap())
            .unwrap()
            .as_str(),
        "shared again"
    );
}
