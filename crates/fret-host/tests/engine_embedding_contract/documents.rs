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
    let mut history = EditHistory::default();
    history.push("edit");
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let open = store.path("confirming");
    assert!(store.set(open, true.into()));
    let mut mount = mount_blueprint(
        &mut tree,
        &mut store,
        parse_blueprint(
            r#"@fret(1)
extern confirming: Bool
export component Main() { if confirming { frame &dialog { button &save } } }"#,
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
    let rejected = history.begin_save().unwrap();
    assert!(history.fail_save(rejected));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(history.is_dirty() && !history.has_in_flight_save());
    assert_eq!(tree.opening_id(dialog), Some(opening));
    let retry = history.begin_save().unwrap();
    assert!(!history.complete_save(rejected));
    assert!(history.complete_save(retry));
    assert_eq!(tree.opening_id(dialog), Some(opening));
    assert!(store.set(open, false.into()));
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(!tree.layers().contains(dialog));
    assert!(!history.is_dirty() && !history.has_in_flight_save());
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
export component Main() { text_input &search(value: ""); text &title(caption); frame &popup }"#,
    );
    let pane = || {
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
        (ui, mount, wakes)
    };
    let (mut left, mut m, local_inbox) = pane();
    let (mut right, mut other, remote_inbox) = pane();
    let old = m.named_node("search").unwrap();
    let occupant = left.tree.occupant_id(old).unwrap();
    preedit(&mut left.tree, left.root, old);
    assert!(
        left.tree
            .dispatch(
                left.root,
                InputEvent::TextCommit("中文".into()),
                Default::default()
            )
            .consumed
    );
    assert_eq!(left.tree.text_edit(old).unwrap().draft(), "中文");
    assert!(right.tree.focused().is_none());
    let mut tags = SelectionCore::new(SelectionMode::Multiple);
    let mut delta = SelectionDelta::default();
    let mut history = EditHistory::default();
    let first = Page([11, 12]);
    let second = Page([21, 22]);
    tags.add(&11, &first, &mut delta);
    tags.add(&12, &first, &mut delta);
    tags.add(&21, &second, &mut delta);
    assert_eq!(tags.len(), 3);
    tags.remove(&11, &mut delta);
    history.push(11);
    assert!(!tags.contains(&11));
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
    reopen_mid_exit(&mut left.tree, left.root, m.named_node("popup").unwrap());
    let path = left.store.path("caption");
    assert!(left.store.set(path, "local A".into()));
    m.flush(&mut left.tree, &mut left.store).unwrap();
    other.flush(&mut right.tree, &mut right.store).unwrap();
    let revision = left.store.inspect_path(path).unwrap().revision.unwrap();
    let stale = (*following.targets().first().unwrap(), revision);
    pinned.set_selection(b.document, [b.target]);
    following.set_selection(b.document, [b.target]);
    assert_eq!(pinned.targets(), [a]);
    assert_eq!(following.targets(), [b]);
    let before = left.wake_demand(0).demand;
    assert!(publisher.set("caption", "remote B".into()));
    // The publisher signals its shared inbox. Only effective changes schedule a pane.
    assert!(!left.store.has_pending_fallback());
    assert!(right.store.has_pending_fallback());
    assert_eq!(local_inbox.load(Ordering::Relaxed), 1);
    assert_eq!(left.store.sync_fallback(), 0);
    assert_eq!(left.wake_demand(0).demand, before);
    assert!(!left.store.has_pending_fallback());
    assert_eq!(remote_inbox.load(Ordering::Relaxed), 1);
    other.flush(&mut right.tree, &mut right.store).unwrap();
    assert!(left.store.set(path, "new A".into()));
    m.flush(&mut left.tree, &mut left.store).unwrap();
    // Replies are addressed to the captured target and version. Neither pane can accept this one.
    let deliver = |controller: &InspectorController, ui: &mut HostedSurface| {
        if controller.targets() != [stale.0] {
            return false;
        }
        let path = ui.store.find_path("caption").unwrap();
        ui.store
            .edit_inspected_path_if_revision(path, stale.1, "late A".into())
            .unwrap_or(false)
    };
    assert_ne!(following.targets(), [stale.0]);
    assert!(!deliver(&following, &mut right));
    assert!(!deliver(&pinned, &mut left));
    assert!(
        left.store
            .edit_inspected_path_if_revision(path, stale.1, "late A".into())
            .is_err()
    );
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
}
