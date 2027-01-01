use super::*;
use fret_base::{CONTROL_TAGS, UiSurfaceRuntime};
use fret_core::paint::PaintCache;
use fret_core::text::TextLayoutCache;
use fret_data::{
    UiBlueprint,
    frame::SurfaceFrame,
    patch::MountOptions,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_render::DrawList;

fn preedit(f: &mut Fixture, text: &str) {
    f.event(InputEvent::ImePreedit {
        text: text.into(),
        selection_utf16: None,
    });
}

fn surface_flush<'a>(
    tree: &mut UiTree,
    store: &mut DataStore,
    controls: &mut BaseRuntime,
    mounts: impl IntoIterator<Item = &'a mut MountedBundle>,
) {
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::new();
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree,
            store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        controls,
    )
    .flush(mounts)
    .unwrap();
}

fn tags_blueprint(prefix: &str) -> UiBlueprint {
    let source = format!(
        r#"@fret(1)
struct Candidate {{ id: String; label: String; disabled: Bool }}
extern readonly {prefix}_page: List<Candidate>
extern readonly {prefix}_batch: Int?
extern readonly {prefix}_busy: Bool
extern readonly {prefix}_failed: Bool
extern {prefix}_selected: List<String>
export component Main() {{
    combobox(key: "{prefix}_combo", multiple: true, local_filter: false, value <=> {prefix}_selected,
        results_revision: {prefix}_batch, loading: {prefix}_busy, error: {prefix}_failed) {{
        text_input(key: "{prefix}_search", w: 150px, h: 24px) @wire(headless::Combobox::Input) as export part input
        col(key: "{prefix}_options", w: 230px) @wire(headless::Combobox::Content) as export part content {{
            for item in {prefix}_page key item.id {{
                text(item.label, item_key: item.id, disabled: item.disabled, selectable: false, hit: .opaque, w: 140px, h: 24px) @wire(headless::Combobox::Option) as export part option
            }}
        }}
    }}
}}
"#
    );
    let catalog = fret_base::builtin_descriptor_catalog().unwrap();
    let descriptor = catalog
        .get("fret-base", "combobox")
        .unwrap()
        .try_canonical_json()
        .unwrap();
    let manifest = "[package]\nname='tags'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[controls]\ncatalog='controls.json'";
    UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml".to_owned(), manifest.as_bytes().to_vec()),
            ("main.fret".to_owned(), source.as_bytes().to_vec()),
            (
                "controls.json".to_owned(),
                format!("[{descriptor}]").into_bytes(),
            ),
        ],
    )
    .unwrap()
}

fn seed_prefixed(
    store: &mut DataStore,
    prefix: &str,
    page: &[&str],
    rev: i64,
    busy: bool,
    failed: bool,
) {
    for (suffix, value) in [
        ("selected", list(&[])),
        ("page", candidates(page)),
        ("batch", UiValue::I64(rev)),
        ("busy", busy.into()),
        ("failed", failed.into()),
    ] {
        let path = store.path(&format!("{prefix}_{suffix}"));
        let _ = store.set(path, value);
    }
}

fn mount_prefixed(
    tree: &mut UiTree,
    store: &mut DataStore,
    runtime: &mut BaseRuntime,
    prefix: &str,
) -> (MountedBundle, ControlId, NodeId) {
    let mount = runtime
        .mount(
            tree,
            store,
            tags_blueprint(prefix),
            "Main",
            MountOptions::default(),
        )
        .unwrap();
    let root = find_by_key(
        tree,
        store,
        &mount,
        mount.root(),
        &format!("{prefix}_combo"),
    )
    .unwrap();
    let control = runtime.control(root).unwrap();
    let search = find_by_key(
        tree,
        store,
        &mount,
        mount.root(),
        &format!("{prefix}_search"),
    )
    .unwrap();
    tree.layout(
        LayoutPass::new(ViewportMetrics::new([400.0, 300.0]))
            .for_root(mount.root(), fret_core::layout::RootSizing::Surface),
    );
    assert!(runtime.open_collection(tree, mount.root(), control, SeatId::PRIMARY));
    (mount, control, search)
}

#[test]
fn ime_cancel_delivers_still_current_results_once() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    assert!(f.tree.marked_range_utf16(f.node("search")).is_some());
    f.batch(1, &["current"], false, false);
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    // Deferred until publication in case a same-batch TextCommit follows.
    assert!(messages.pull(&f.tree).is_empty());
    f.flush();
    f.layout();
    assert!(f.tree.marked_range_utf16(f.node("search")).is_none());
    f.assert_open_query("A");
    assert_eq!(f.collection().query_revision(), 1);
    assert!(!f.collection().loading());
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "1 result available");
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
}

#[test]
fn ime_cancel_delivers_still_current_failure_once() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    assert!(messages.pull(&f.tree).is_empty());
    f.flush();
    f.layout();
    f.assert_open_query("A");
    assert_eq!(f.collection().query_revision(), 1);
    assert!(f.collection().results_error());
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "Failed to load results");
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
}

#[test]
fn ime_cancel_clears_pending_failure_when_error_resolves_during_preedit() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    // Error clears and retry yields empty page before composition finishes.
    f.batch(1, &[], false, false);
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    f.flush();
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "0 results available");
}

#[test]
fn ime_cancel_does_not_reannounce_already_announced_outcomes() {
    // Already-announced success.
    let mut f = tags(&[], &[]);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    f.query("A");
    f.batch(1, &["current"], false, false);
    assert_eq!(messages.pull(&f.tree).len(), 1);
    preedit(&mut f, "汉");
    preedit(&mut f, "");
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());

    // Already-announced failure (continue typing directly after AwaitCommit -> "AB", rev 2).
    f.event(InputEvent::TextCommit("B".into()));
    assert_eq!(f.collection().query_revision(), 2);
    f.batch(2, &[], false, true);
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "Failed to load results");
    preedit(&mut f, "汉");
    preedit(&mut f, "");
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
}

#[test]
fn ime_direct_commit_discards_superseded_failure() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    f.event(InputEvent::TextCommit("汉".into()));
    f.flush();
    f.layout();
    assert_eq!(f.collection().query_revision(), 2);
    assert!(messages.pull(&f.tree).is_empty());
    f.batch(2, &["new"], false, false);
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "1 result available");
}

#[test]
fn ime_same_batch_empty_preedit_then_commit_suppresses_obsolete_outcomes() {
    for failed in [true, false] {
        let mut f = tags(&[], &[]);
        f.query("A");
        f.batch(1, &[], true, false);
        let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
        preedit(&mut f, "汉");
        if failed {
            f.batch(1, &[], false, true);
        } else {
            f.batch(1, &["old"], false, false);
        }
        assert!(messages.pull(&f.tree).is_empty());
        preedit(&mut f, "");
        f.event(InputEvent::TextCommit("汉".into()));
        f.flush();
        f.layout();
        assert_eq!(f.collection().query_revision(), 2);
        assert!(messages.pull(&f.tree).is_empty(), "failed={failed}");
        f.batch(2, &["new"], false, false);
        let received = messages.pull(&f.tree);
        assert_eq!(received.len(), 1);
        assert_eq!(received[0].text(), "1 result available");
    }
}

#[test]
fn ime_cross_frame_clear_then_commit_announces_old_then_new() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    // Frame 1: clear preedit and publish.
    preedit(&mut f, "");
    f.flush();
    let frame1 = messages.pull(&f.tree);
    assert_eq!(frame1.len(), 1);
    assert_eq!(frame1[0].text(), "Failed to load results");
    // Frame 2: commit new query.
    f.event(InputEvent::TextCommit("汉".into()));
    f.flush();
    assert_eq!(f.collection().query_revision(), 2);
    assert!(messages.pull(&f.tree).is_empty());
    f.batch(2, &["fresh"], false, false);
    let frame2 = messages.pull(&f.tree);
    assert_eq!(frame2.len(), 1);
    assert_eq!(frame2[0].text(), "1 result available");
}

#[test]
fn ime_restarting_preedit_before_flush_keeps_deferral_until_final_cancel() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    preedit(&mut f, "");
    preedit(&mut f, "字");
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    f.flush();
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "Failed to load results");
}

#[test]
fn ime_duplicate_empty_preedit_cancels_are_deduplicated() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &["only"], false, false);
    for _ in 0..4 {
        preedit(&mut f, "");
        preedit(&mut f, "字");
        preedit(&mut f, "");
    }
    preedit(&mut f, "");
    f.flush();
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "1 result available");
}

#[test]
fn ime_popup_closed_before_settle_and_reopened_does_not_announce_stale_failure() {
    // Case 1: closed before preedit ends.
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    assert!(f.tree.close_layer(f.node("options")));
    f.flush();
    preedit(&mut f, "");
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
    f.open();
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());

    // Case 2: closed on empty query (revision 0) after empty preedit, before flush.
    let mut f = tags(&[], &[]);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(0, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    assert!(f.tree.close_layer(f.node("options")));
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
    f.open();
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());
    // Clearing error then failing again announces once.
    f.batch(0, &[], false, false);
    assert!(messages.pull(&f.tree).is_empty());
    f.batch(0, &[], false, true);
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "Failed to load results");
}

#[test]
fn ime_control_unmounted_before_settle_does_not_panic_or_leak() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    preedit(&mut f, "");
    // Unmount before flush while pending_ime_announcements holds this control.
    f.runtime.unmount(&mut f.tree, &mut f.store, &mut f.mount);
    // Mount a fresh control reusing the slot; no panic and no stale announcement.
    seed_prefixed(&mut f.store, "fresh", &[], 0, false, false);
    let (mut fresh_mount, _, _) =
        mount_prefixed(&mut f.tree, &mut f.store, &mut f.runtime, "fresh");
    let mut messages = f.tree.subscribe_a11y_announcements(fresh_mount.root());
    f.runtime
        .flush(&mut f.tree, &mut f.store, &mut fresh_mount)
        .unwrap();
    assert!(messages.pull(&f.tree).is_empty());
}

#[test]
fn ime_multiple_mounts_in_one_runtime_stay_isolated_and_settle_together() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut runtime = BaseRuntime::default();
    seed_prefixed(&mut store, "a", &[], 0, false, false);
    seed_prefixed(&mut store, "b", &[], 0, false, false);
    let (mut mount_a, control_a, search_a) =
        mount_prefixed(&mut tree, &mut store, &mut runtime, "a");
    let (mut mount_b, control_b, search_b) =
        mount_prefixed(&mut tree, &mut store, &mut runtime, "b");
    let mut msg_a = tree.subscribe_a11y_announcements(mount_a.root());
    let mut msg_b = tree.subscribe_a11y_announcements(mount_b.root());

    // Seed both mounts with committed revision 1 before starting IME sessions
    // (fret-core holds a single-seat AwaitCommit stamp across an empty ImePreedit).
    assert!(tree.set_focus_in(mount_a.root(), search_a));
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_a.root(),
        InputEvent::TextCommit("A".into()),
        Default::default(),
    );
    assert_eq!(runtime.collection(control_a).unwrap().query_revision(), 1);
    assert!(tree.set_focus_in(mount_b.root(), search_b));
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_b.root(),
        InputEvent::TextCommit("B".into()),
        Default::default(),
    );
    assert_eq!(runtime.collection(control_b).unwrap().query_revision(), 1);

    // 1. Mount A: start preedit, deliver rev 1 (suppressed while composing), cancel IME (queued).
    assert!(tree.set_focus_in(mount_a.root(), search_a));
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_a.root(),
        InputEvent::ImePreedit {
            text: "甲".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    seed_prefixed(&mut store, "a", &["alpha"], 1, false, false);
    surface_flush(
        &mut tree,
        &mut store,
        &mut runtime,
        [&mut mount_a, &mut mount_b],
    );
    assert!(msg_a.pull(&tree).is_empty());
    assert!(msg_b.pull(&tree).is_empty());
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_a.root(),
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    // Move focus to B (leaving A's popup open and its queued cancel pending).
    assert!(tree.set_focus_in(mount_b.root(), search_b));
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_b.root(),
        InputEvent::ImePreedit {
            text: "乙".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    seed_prefixed(&mut store, "b", &[], 1, false, true);
    // Flush both: A settles its queued cancel, B stays silent while composing.
    surface_flush(
        &mut tree,
        &mut store,
        &mut runtime,
        [&mut mount_a, &mut mount_b],
    );
    let received_a = msg_a.pull(&tree);
    assert_eq!(received_a.len(), 1);
    assert_eq!(received_a[0].text(), "1 result available");
    assert!(msg_b.pull(&tree).is_empty());

    // 2. Cancel IME in B; flushing A alone must NOT settle B.
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_b.root(),
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    runtime.flush(&mut tree, &mut store, &mut mount_a).unwrap();
    assert!(msg_a.pull(&tree).is_empty());
    assert!(msg_b.pull(&tree).is_empty());

    // 3. Flush both mounts: B settles once, A does not repeat.
    surface_flush(
        &mut tree,
        &mut store,
        &mut runtime,
        [&mut mount_a, &mut mount_b],
    );
    assert!(msg_a.pull(&tree).is_empty());
    let received_b = msg_b.pull(&tree);
    assert_eq!(received_b.len(), 1);
    assert_eq!(received_b[0].text(), "Failed to load results");

    // 4. Simultaneous queued cancels in A and B settle together in one shared flush.
    assert!(tree.set_focus_in(mount_a.root(), search_a));
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_a.root(),
        InputEvent::ImePreedit {
            text: "丙".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    seed_prefixed(&mut store, "a", &["alpha", "apricot"], 1, false, false);
    runtime.flush(&mut tree, &mut store, &mut mount_a).unwrap();
    assert!(msg_a.pull(&tree).is_empty());
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_a.root(),
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    assert!(tree.set_focus_in(mount_b.root(), search_b));
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_b.root(),
        InputEvent::ImePreedit {
            text: "丁".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    seed_prefixed(&mut store, "b", &["birch"], 1, false, false);
    runtime.flush(&mut tree, &mut store, &mut mount_b).unwrap();
    assert!(msg_b.pull(&tree).is_empty());
    // Flushing B alone did not consume A's queued cancel.
    assert!(msg_a.pull(&tree).is_empty());
    runtime.dispatch(
        &mut tree,
        &mut store,
        mount_b.root(),
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    surface_flush(
        &mut tree,
        &mut store,
        &mut runtime,
        [&mut mount_a, &mut mount_b],
    );
    let received_a = msg_a.pull(&tree);
    let received_b = msg_b.pull(&tree);
    assert_eq!(received_a.len(), 1);
    assert_eq!(received_a[0].text(), "2 results available");
    assert_eq!(received_b.len(), 1);
    assert_eq!(received_b[0].text(), "1 result available");
}

#[test]
fn ime_primary_and_additional_runtime_settle_independently() {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut primary = BaseRuntime::default();
    let mut additional = BaseRuntime::default();
    seed_prefixed(&mut store, "p", &[], 0, false, false);
    seed_prefixed(&mut store, "s", &[], 0, false, false);
    let (mut mount_p, control_p, search_p) =
        mount_prefixed(&mut tree, &mut store, &mut primary, "p");
    let (mut mount_s, control_s, search_s) =
        mount_prefixed(&mut tree, &mut store, &mut additional, "s");
    let mut msg_p = tree.subscribe_a11y_announcements(mount_p.root());
    let mut msg_s = tree.subscribe_a11y_announcements(mount_s.root());

    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::new();

    // Commit rev 1 on both mounts before starting IME sessions on the shared primary seat.
    assert!(tree.set_focus_in(mount_p.root(), search_p));
    primary.dispatch(
        &mut tree,
        &mut store,
        mount_p.root(),
        InputEvent::TextCommit("P".into()),
        Default::default(),
    );
    assert_eq!(primary.collection(control_p).unwrap().query_revision(), 1);
    assert!(tree.set_focus_in(mount_s.root(), search_s));
    additional.dispatch(
        &mut tree,
        &mut store,
        mount_s.root(),
        InputEvent::TextCommit("S".into()),
        Default::default(),
    );
    assert_eq!(
        additional.collection(control_s).unwrap().query_revision(),
        1
    );

    // Primary runtime: compose, receive result while composing (suppressed), then cancel (queued).
    assert!(tree.set_focus_in(mount_p.root(), search_p));
    primary.dispatch(
        &mut tree,
        &mut store,
        mount_p.root(),
        InputEvent::ImePreedit {
            text: "一".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    seed_prefixed(&mut store, "p", &["one"], 1, false, false);
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        &mut primary,
    )
    .flush_with_controller_mount([&mut mount_p], (&mut mount_s, &mut additional))
    .unwrap();
    assert!(msg_p.pull(&tree).is_empty());
    primary.dispatch(
        &mut tree,
        &mut store,
        mount_p.root(),
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );

    // Additional runtime: compose, receive failure while composing.
    assert!(tree.set_focus_in(mount_s.root(), search_s));
    additional.dispatch(
        &mut tree,
        &mut store,
        mount_s.root(),
        InputEvent::ImePreedit {
            text: "二".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    seed_prefixed(&mut store, "s", &[], 1, false, true);
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        &mut primary,
    )
    .flush_with_controller_mount([&mut mount_p], (&mut mount_s, &mut additional))
    .unwrap();
    let received_p = msg_p.pull(&tree);
    assert_eq!(received_p.len(), 1);
    assert_eq!(received_p[0].text(), "1 result available");
    assert!(msg_s.pull(&tree).is_empty());

    // Cancel IME on additional runtime: flushing primary alone must not settle additional.
    additional.dispatch(
        &mut tree,
        &mut store,
        mount_s.root(),
        InputEvent::ImePreedit {
            text: "".into(),
            selection_utf16: None,
        },
        Default::default(),
    );
    primary.flush(&mut tree, &mut store, &mut mount_p).unwrap();
    assert!(msg_p.pull(&tree).is_empty());
    assert!(msg_s.pull(&tree).is_empty());

    // publish_with_controller_mount settles additional runtime exactly once.
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut tree,
            store: &mut store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        &mut primary,
    )
    .publish_with_controller_mount([&mut mount_p], (&mut mount_s, &mut additional))
    .unwrap();
    assert!(msg_p.pull(&tree).is_empty());
    let received_s = msg_s.pull(&tree);
    assert_eq!(received_s.len(), 1);
    assert_eq!(received_s[0].text(), "Failed to load results");
}

#[test]
fn ime_standalone_reconcile_and_bundle_flush_settle_announcements() {
    // Standalone BaseRuntime::reconcile (no BaseRuntime::flush).
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &["solo"], false, false);
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    assert!(messages.pull(&f.tree).is_empty());
    let delta = f.mount.take_delta(&mut f.store);
    f.runtime
        .reconcile(&mut f.tree, &mut f.store, &f.mount, &delta);
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "1 result available");

    // Direct MountedBundle flushed via flush_bundle, reconcile_bundle, and flush_with_mount_deltas.
    let source = r#"@fret(1)
export component Main() {
    combobox(key: "combo", local_filter: false) {
        text_input(key: "search", w: 140px, h: 24px) @wire(headless::Combobox::Input) as export part input
        col(key: "options", w: 140px, h: 40px) @wire(headless::Combobox::Content) as export part content
    }
}
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    for mode in 0..3 {
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut runtime = BaseRuntime::default();
        let mut mount = bundle
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_tags(CONTROL_TAGS),
            )
            .unwrap();
        runtime
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .unwrap();
        let root = tree.find_by_key(mount.root(), "combo").unwrap();
        let control = runtime.control(root).unwrap();
        let search = tree.find_by_key(mount.root(), "search").unwrap();
        assert!(runtime.set_collection_results(
            &mut tree,
            control,
            0,
            vec![fret_base::CollectionItem::new("init", "Init")],
        ));
        assert!(runtime.open_collection(&mut tree, mount.root(), control, SeatId::PRIMARY));
        assert!(tree.set_focus_in(mount.root(), search));
        let mut messages = tree.subscribe_a11y_announcements(mount.root());
        runtime.dispatch(
            &mut tree,
            &mut store,
            mount.root(),
            InputEvent::TextCommit("Q".into()),
            Default::default(),
        );
        runtime.dispatch(
            &mut tree,
            &mut store,
            mount.root(),
            InputEvent::ImePreedit {
                text: "中".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        assert!(runtime.set_collection_results(
            &mut tree,
            control,
            1,
            vec![fret_base::CollectionItem::new("hit", "Hit")],
        ));
        assert!(messages.pull(&tree).is_empty(), "mode={mode}");
        runtime.dispatch(
            &mut tree,
            &mut store,
            mount.root(),
            InputEvent::ImePreedit {
                text: "".into(),
                selection_utf16: None,
            },
            Default::default(),
        );
        assert!(messages.pull(&tree).is_empty(), "mode={mode}");
        match mode {
            0 => runtime
                .flush_bundle(&mut tree, &mut store, &mut mount)
                .unwrap(),
            1 => runtime.reconcile_bundle(&mut tree, &mut store, &mut mount),
            _ => {
                let mut text = TextLayoutCache::new();
                let mut paint_cache = PaintCache::default();
                let mut draw_list = DrawList::new();
                UiSurfaceRuntime::new(
                    SurfaceFrame {
                        tree: &mut tree,
                        store: &mut store,
                        text: &mut text,
                        paint_cache: &mut paint_cache,
                        draw_list: &mut draw_list,
                    },
                    &mut runtime,
                )
                .flush_with_mount_deltas([&mut mount], |_, _, _, _| {})
                .unwrap();
            }
        }
        let received = messages.pull(&tree);
        assert_eq!(received.len(), 1, "mode={mode}");
        assert_eq!(received[0].text(), "1 result available", "mode={mode}");
    }
}

#[test]
fn ime_projection_between_empty_preedit_and_commit_does_not_announce_early() {
    // 1. open_collection between empty preedit and TextCommit must not flush stale failure.
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    assert!(messages.pull(&f.tree).is_empty());
    preedit(&mut f, "");
    assert!(
        f.runtime
            .open_collection(&mut f.tree, f.mount.root(), f.control, SeatId::PRIMARY)
    );
    assert!(messages.pull(&f.tree).is_empty());
    f.event(InputEvent::TextCommit("x".into()));
    assert_eq!(f.collection().query_revision(), 2);
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());

    // 2. set_collection_results between empty preedit and TextCommit must not announce rev 1 early.
    let virtual_source = r#"@fret(1)
export component Main() {
    combobox(key: "combo", local_filter: false) {
        text_input(key: "search", w: 140px, h: 24px) @wire(headless::Combobox::Input) as export part input
        col(key: "options", w: 140px, h: 40px) @wire(headless::Combobox::Content) as export part content
    }
}
"#;
    let mut vf = Fixture::new(virtual_source);
    assert!(vf.runtime.set_collection_results(
        &mut vf.tree,
        vf.control,
        0,
        vec![fret_base::CollectionItem::new("init", "Init")],
    ));
    vf.open();
    vf.query("A");
    let mut vmsg = vf.tree.subscribe_a11y_announcements(vf.mount.root());
    preedit(&mut vf, "汉");
    preedit(&mut vf, "");
    assert!(vf.runtime.set_collection_results(
        &mut vf.tree,
        vf.control,
        1,
        vec![fret_base::CollectionItem::new("stale", "Stale")],
    ));
    assert!(vmsg.pull(&vf.tree).is_empty());
    vf.event(InputEvent::TextCommit("x".into()));
    assert_eq!(vf.collection().query_revision(), 2);
    vf.flush();
    assert!(vmsg.pull(&vf.tree).is_empty());

    // Without a superseding TextCommit, flush settles the queued announcement once.
    preedit(&mut vf, "字");
    preedit(&mut vf, "");
    assert!(vf.runtime.set_collection_results(
        &mut vf.tree,
        vf.control,
        2,
        vec![fret_base::CollectionItem::new("fresh", "Fresh")],
    ));
    assert!(vmsg.pull(&vf.tree).is_empty());
    vf.flush();
    let received = vmsg.pull(&vf.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "1 result available");
}

#[test]
fn ime_refresh_for_input_between_empty_preedit_and_commit_preserves_deferral() {
    let input = fret_data::frame::SurfaceFrameInput::new(
        NodeId::default(),
        ViewportMetrics::new([400.0, 300.0]),
        1.0,
        0.0,
    );

    // 1. refresh_for_input followed by TextCommit suppresses the obsolete failure.
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    preedit(&mut f, "");
    let mut frame_input = input;
    frame_input.root = f.mount.root();
    let mut text = TextLayoutCache::new();
    let mut paint_cache = PaintCache::default();
    let mut draw_list = DrawList::new();
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut f.tree,
            store: &mut f.store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        &mut f.runtime,
    )
    .refresh_for_input(frame_input, [&mut f.mount])
    .unwrap();
    assert!(messages.pull(&f.tree).is_empty());
    f.event(InputEvent::TextCommit("x".into()));
    assert_eq!(f.collection().query_revision(), 2);
    f.flush();
    assert!(messages.pull(&f.tree).is_empty());

    // 2. refresh_for_input without TextCommit leaves the queued failure for the real flush.
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(1, &[], true, false);
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    preedit(&mut f, "汉");
    f.batch(1, &[], false, true);
    preedit(&mut f, "");
    let mut frame_input = input;
    frame_input.root = f.mount.root();
    UiSurfaceRuntime::new(
        SurfaceFrame {
            tree: &mut f.tree,
            store: &mut f.store,
            text: &mut text,
            paint_cache: &mut paint_cache,
            draw_list: &mut draw_list,
        },
        &mut f.runtime,
    )
    .refresh_for_input(frame_input, [&mut f.mount])
    .unwrap();
    assert!(messages.pull(&f.tree).is_empty());
    f.flush();
    let received = messages.pull(&f.tree);
    assert_eq!(received.len(), 1);
    assert_eq!(received[0].text(), "Failed to load results");
}

#[test]
fn ime_escape_and_cancel_events_defer_and_settle_once() {
    for use_escape in [true, false] {
        for failed in [false, true] {
            let mut f = tags(&[], &[]);
            f.query("A");
            f.batch(1, &[], true, false);
            let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
            preedit(&mut f, "汉");
            assert!(f.tree.marked_range_utf16(f.node("search")).is_some());
            if failed {
                f.batch(1, &[], false, true);
            } else {
                f.batch(1, &["hit"], false, false);
            }
            assert!(messages.pull(&f.tree).is_empty());
            if use_escape {
                f.key(KeyCode::Escape);
            } else {
                f.event(InputEvent::Cancel {
                    seat: SeatId::PRIMARY,
                    device: fret_core::ActiveInputDevice::Keyboard,
                });
            }
            assert!(
                f.tree.marked_range_utf16(f.node("search")).is_none(),
                "use_escape={use_escape} failed={failed}"
            );
            assert_eq!(f.collection().inline_input_value(), "A");
            assert!(messages.pull(&f.tree).is_empty());
            f.flush();
            let received = messages.pull(&f.tree);
            assert_eq!(
                received.len(),
                1,
                "use_escape={use_escape} failed={failed} received={received:?}"
            );
            let expected = if failed {
                "Failed to load results"
            } else {
                "1 result available"
            };
            assert_eq!(received[0].text(), expected);
            f.flush();
            assert!(messages.pull(&f.tree).is_empty());
        }
    }
}

#[test]
fn ime_input_part_session_reset_on_reload_clears_stale_pending_failure() {
    fn build(max_length: usize) -> UiBlueprint {
        let source = TAGS.replace(
            r#"text_input(key: "search", w: 150px, h: 24px)"#,
            &format!(r#"text_input(key: "search", max_length: {max_length}, w: 150px, h: 24px)"#),
        );
        let catalog = fret_base::builtin_descriptor_catalog().unwrap();
        let descriptor = catalog
            .get("fret-base", "combobox")
            .unwrap()
            .try_canonical_json()
            .unwrap();
        let manifest = "[package]\nname='tags'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[controls]\ncatalog='controls.json'";
        UiBlueprint::from_package_files(
            "",
            [
                ("fret.toml".to_owned(), manifest.as_bytes().to_vec()),
                ("main.fret".to_owned(), source.as_bytes().to_vec()),
                (
                    "controls.json".to_owned(),
                    format!("[{descriptor}]").into_bytes(),
                ),
            ],
        )
        .unwrap()
    }

    for cleared_preedit_before_reload in [false, true] {
        let mut store = DataStore::new();
        for (name, value) in [
            ("metadata", metadata(&[])),
            ("selected", list(&[])),
            ("page", candidates(&[])),
            ("batch", UiValue::I64(0)),
            ("busy", false.into()),
            ("failed", false.into()),
        ] {
            let path = store.path(name);
            assert!(store.set(path, value));
        }
        let mut tree = UiTree::new();
        let mut runtime = BaseRuntime::default();
        let mount = runtime
            .mount(&mut tree, &mut store, build(32), "Main", Default::default())
            .unwrap();
        let combo = find_by_key(&tree, &store, &mount, mount.root(), "combo").unwrap();
        let control = runtime.control(combo).unwrap();
        let mut f = Fixture {
            tree,
            store,
            runtime,
            mount,
            control,
        };
        f.layout();
        f.open();
        let search = f.node("search");
        f.query("A");
        f.batch(1, &[], true, false);
        let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
        preedit(&mut f, "汉");
        f.batch(1, &[], false, true);
        assert!(messages.pull(&f.tree).is_empty());
        if cleared_preedit_before_reload {
            preedit(&mut f, "");
            assert!(messages.pull(&f.tree).is_empty());
        }
        let mut saw_input_reset = false;
        let mut saw_combo_reset = false;
        f.runtime
            .reload_with_mount_deltas(
                &mut f.tree,
                &mut f.store,
                &mut f.mount,
                build(16),
                |_, _, _, delta| {
                    saw_input_reset |= delta.sessions_reset.contains(&search);
                    saw_combo_reset |= delta.sessions_reset.contains(&combo);
                },
            )
            .unwrap();
        assert!(saw_input_reset, "expected INPUT part in sessions_reset");
        assert!(
            !saw_combo_reset,
            "combobox root should stay alive without reset"
        );
        assert_eq!(f.runtime.control(combo), Some(control));
        assert!(
            messages.pull(&f.tree).is_empty(),
            "cleared_preedit_before_reload={cleared_preedit_before_reload}"
        );
        f.flush();
        assert!(messages.pull(&f.tree).is_empty());
    }
}

#[test]
fn ime_input_part_key_replacement_on_reload_clears_stale_pending_failure() {
    fn build(input_key: &str) -> UiBlueprint {
        let source = format!(
            r#"@fret(1)
struct Candidate {{ id: String; label: String; disabled: Bool }}
extern readonly page: List<Candidate>
extern readonly batch: Int?
extern readonly busy: Bool
extern readonly failed: Bool
extern selected: List<String>
export component Main() {{
    combobox(key: "combo", multiple: true, local_filter: false, value <=> selected,
        results_revision: batch, loading: busy, error: failed) {{
        button(key: "trigger", w: 180px, h: 24px) @wire(headless::Combobox::Trigger) as export part trigger
        col(key: "options", w: 230px) @wire(headless::Combobox::Content) as export part content {{
            text_input(key: "{input_key}", w: 150px, h: 24px) @wire(headless::Combobox::Input) as export part input
            for item in page key item.id {{
                text(item.label, item_key: item.id, disabled: item.disabled, selectable: false, hit: .opaque, w: 140px, h: 24px) @wire(headless::Combobox::Option) as export part option
            }}
        }}
    }}
}}
"#
        );
        let catalog = fret_base::builtin_descriptor_catalog().unwrap();
        let descriptor = catalog
            .get("fret-base", "combobox")
            .unwrap()
            .try_canonical_json()
            .unwrap();
        let manifest = "[package]\nname='tags'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[controls]\ncatalog='controls.json'";
        UiBlueprint::from_package_files(
            "",
            [
                ("fret.toml".to_owned(), manifest.as_bytes().to_vec()),
                ("main.fret".to_owned(), source.as_bytes().to_vec()),
                (
                    "controls.json".to_owned(),
                    format!("[{descriptor}]").into_bytes(),
                ),
            ],
        )
        .unwrap()
    }

    for cleared_preedit_before_reload in [false, true] {
        let mut store = DataStore::new();
        for (name, value) in [
            ("selected", list(&[])),
            ("page", candidates(&[])),
            ("batch", UiValue::I64(0)),
            ("busy", false.into()),
            ("failed", false.into()),
        ] {
            let path = store.path(name);
            assert!(store.set(path, value));
        }
        let mut tree = UiTree::new();
        let mut runtime = BaseRuntime::default();
        let mount = runtime
            .mount(
                &mut tree,
                &mut store,
                build("search"),
                "Main",
                Default::default(),
            )
            .unwrap();
        let combo = find_by_key(&tree, &store, &mount, mount.root(), "combo").unwrap();
        let control = runtime.control(combo).unwrap();
        let mut f = Fixture {
            tree,
            store,
            runtime,
            mount,
            control,
        };
        f.layout();
        f.open();
        let old_search = f.node("search");
        assert!(f.tree.set_focus_in(f.mount.root(), old_search));
        f.query("A");
        f.batch(1, &[], true, false);
        let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
        preedit(&mut f, "汉");
        f.batch(1, &[], false, true);
        assert!(messages.pull(&f.tree).is_empty());
        if cleared_preedit_before_reload {
            preedit(&mut f, "");
            assert!(messages.pull(&f.tree).is_empty());
        }
        let mut saw_old_removed = false;
        let mut saw_combo_removed = false;
        let mut saw_combo_reset = false;
        f.runtime
            .reload_with_mount_deltas(
                &mut f.tree,
                &mut f.store,
                &mut f.mount,
                build("search_v2"),
                |_, _, _, delta| {
                    saw_old_removed |= delta.removed.contains(&old_search);
                    saw_combo_removed |= delta.removed.contains(&combo);
                    saw_combo_reset |= delta.sessions_reset.contains(&combo);
                },
            )
            .unwrap();
        assert!(
            saw_old_removed,
            "expected old INPUT part to be detached/removed"
        );
        assert!(
            !saw_combo_removed && !saw_combo_reset,
            "combobox root must survive reload"
        );
        assert_eq!(f.runtime.control(combo), Some(control));
        assert!(
            f.collection().open_state(&f.tree).presented,
            "combobox popup must remain open across INPUT key replacement"
        );
        let new_search = find_by_key(&f.tree, &f.store, &f.mount, f.mount.root(), "search_v2")
            .expect("replacement INPUT part");
        assert_ne!(new_search, old_search);
        assert_eq!(f.collection().query_revision(), 1);
        assert!(
            messages.pull(&f.tree).is_empty(),
            "cleared_preedit_before_reload={cleared_preedit_before_reload}"
        );
        f.flush();
        assert!(messages.pull(&f.tree).is_empty());
        // Focus new editor and cancel an empty preedit: still no stale failure announcement.
        assert!(f.tree.set_focus_in(f.mount.root(), new_search));
        preedit(&mut f, "");
        f.flush();
        assert!(messages.pull(&f.tree).is_empty());
    }
}
