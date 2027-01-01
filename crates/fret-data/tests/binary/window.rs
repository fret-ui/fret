use fret_core::{InputEvent, UiTree};
use fret_data::{
    DataStore, ValueKey,
    patch::{
        MountOptions, ReloadDecision, ReloadResetReason, VirtualAdapterSnapshot, VirtualAdapters,
        VirtualRowSize,
    },
};

use super::module;

fn snapshot(revision: u64, key: u64, text: &str) -> VirtualAdapterSnapshot {
    VirtualAdapterSnapshot::new(
        1,
        revision,
        vec![(ValueKey::U64(key), text.into())],
        0..1,
        VirtualRowSize::Fixed(20.0),
    )
    .unwrap()
}

#[test]
fn same_image_reload_reports_the_sessions_reset_by_a_recycled_window() {
    let bytes = include_bytes!("fixtures/window.fretb");
    let program = module(bytes, Default::default());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 10, "First")).unwrap();
    let mut mount = program
        .mount_with_virtual_adapters(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default().with(|options| options.track_changes = true),
            adapters,
        )
        .unwrap();
    let _ = mount.take_delta(&mut store);
    let list = mount.named_node("list").unwrap();
    let fallback = mount.named_node("fallback").unwrap();
    let editor = tree.children(list)[0];
    let occupant = tree.occupant_id(editor).unwrap();
    let root = mount.root();
    assert!(tree.set_focus_in(root, fallback));
    assert!(tree.set_focus_in(root, editor));
    let _ = tree.dispatch(
        root,
        InputEvent::TextCommit(" draft".into()),
        Default::default(),
    );
    assert_eq!(tree.focused(), Some(editor));
    assert_ne!(tree.text_edit(editor).unwrap().draft(), "First");

    let group = tree.parent(fallback).unwrap();
    let keyed = tree.find_by_key(group, "evidence").unwrap();
    let (ordinal, &unkeyed) = tree.children(group).iter().enumerate().next_back().unwrap();
    let instance = mount.instance(unkeyed).unwrap();
    assert_eq!(instance, mount.root_instance());

    mount
        .stage_virtual_adapter("rows", snapshot(2, 20, "Second"))
        .unwrap();
    mount
        .reload_module(&mut tree, &mut store, module(bytes, Default::default()))
        .unwrap();
    let impact = mount.reload_impact().unwrap();
    let entry = |node| {
        impact
            .survivors
            .iter()
            .find(|entry| entry.previous() == node)
            .unwrap()
    };
    assert_eq!(tree.children(list), [editor]);
    assert!(!occupant.is_live_in(&tree));
    assert_eq!(tree.text_edit(editor).unwrap().draft(), "Second");
    assert_ne!(tree.focused(), Some(editor));
    assert_eq!(entry(editor).current(), Some(editor));
    let reset = ReloadDecision::Reset(ReloadResetReason::OccupantChanged);
    assert_eq!(entry(editor).decision(), reset);
    assert_eq!(entry(editor).resources().retained_state(), reset);
    assert_eq!(entry(editor).resources().editor(), reset);
    assert_eq!(entry(editor).resources().focus(), reset);
    assert_eq!(entry(editor).resources().event_route(), reset);
    assert_eq!(entry(fallback).decision(), ReloadDecision::Preserve);
    assert_eq!(
        entry(fallback).evidence().handle().map(|s| s.as_str()),
        Some("fallback")
    );
    assert_eq!(
        entry(keyed).evidence().key().map(|s| s.as_str()),
        Some("evidence")
    );
    assert_eq!(entry(unkeyed).evidence().ordinal(), Some(ordinal));
    assert_eq!(entry(unkeyed).evidence().instance(), Some(instance));
    assert!(impact.entering.is_empty());
    let delta = mount.take_delta(&mut store);
    assert_eq!(delta.sessions_reset, [editor]);
}

#[test]
fn immediate_window_publication_respects_source_tracking() {
    let program = module(include_bytes!("fixtures/window.fretb"), Default::default());
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut adapters = VirtualAdapters::default();
    adapters.insert("rows", snapshot(1, 10, "First")).unwrap();
    let mut mount = program
        .mount_with_virtual_adapters(
            &mut tree,
            &mut store,
            "Main",
            MountOptions::default(),
            adapters,
        )
        .unwrap();
    let list = mount.named_node("list").unwrap();
    let before = tree.occupant_id(tree.children(list)[0]).unwrap();
    mount
        .set_virtual_adapter(&mut tree, &mut store, "rows", snapshot(2, 20, "Second"))
        .unwrap();
    assert!(!before.is_live_in(&tree));
    assert_eq!(mount.virtual_viewport_snapshot(list).unwrap().revision(), 2);
    assert_eq!(mount.take_delta(&mut store), Default::default());
}
