use super::*;
use fret_base::{CollectionAnnouncement, PartId};
use fret_core::NavDirection;

const TAGS: &str = r#"@fret(1)
struct Tag { id: String; label: String; removable: Bool; reason: String }
extern readonly metadata: List<Tag>
extern readonly page: List<String>
extern readonly batch: Int
extern readonly busy: Bool
extern readonly failed: Bool
extern selected: List<String>
action create_tag(String) = "tags.create"
action submit_form() = "tags.submit"
component TagInput() {
    combobox(key: "combo", multiple: true, local_filter: false, value <=> selected,
        selected_items: metadata, results_revision: batch, loading: busy, error: failed) {
        on create(query) => emit create_tag(query)
        row {
            for tag in selected key tag {
                text(tag, item_key: tag, w: 50px, h: 24px) as export part chip
            }
            text_input(key: "search", w: 150px, h: 24px) as export part input
        }
        col(key: "options", w: 230px) as export part content {
            for item in page key item {
                text(item, item_key: item, selectable: false, hit: .opaque, w: 140px, h: 24px) as export part option
            }
            text("Empty", key: "empty") as export part empty
            text("Loading", key: "loading") as export part loading
        }
    }
}
export component Main() {
    form {
        on submit => emit submit_form()
        field {
            row as export part input {
                TagInput
            }
        }
        button(w: 24px, h: 24px) as export part trigger
    }
}
"#;

fn list(values: &[&str]) -> UiValue {
    UiValue::List(values.iter().copied().map(UiValue::from).collect())
}

fn tags(selected: &[&str], page: &[&str]) -> Fixture {
    let mut store = DataStore::new();
    let metadata = UiValue::List(
        [
            ("B", "Birch", true, ""),
            ("A", "Alder", true, ""),
            ("X", "Archived", false, "Access revoked"),
        ]
        .into_iter()
        .map(|(id, label, removable, reason)| {
            UiValue::Object(std::sync::Arc::new(
                [
                    ("id".into(), id.into()),
                    ("label".into(), label.into()),
                    ("removable".into(), UiValue::Bool(removable)),
                    ("reason".into(), reason.into()),
                ]
                .into(),
            ))
        })
        .collect(),
    );
    for (name, value) in [
        ("metadata", metadata),
        ("selected", list(selected)),
        ("page", list(page)),
        ("batch", UiValue::I64(0)),
        ("busy", false.into()),
        ("failed", false.into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    let catalog = fret_base::builtin_descriptor_catalog().unwrap();
    let descriptor = catalog
        .get("fret-base", "combobox")
        .unwrap()
        .try_canonical_json()
        .unwrap();
    let manifest = "[package]\nname='tags'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n[controls]\ncatalog='controls.json'";
    let blueprint = fret_data::UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml".to_owned(), manifest.as_bytes().to_vec()),
            ("main.fret".to_owned(), TAGS.as_bytes().to_vec()),
            (
                "controls.json".to_owned(),
                format!("[{descriptor}]").into_bytes(),
            ),
        ],
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut runtime = BaseRuntime::default();
    let mount = runtime
        .mount(&mut tree, &mut store, blueprint, "Main", Default::default())
        .unwrap();
    let root = find_by_key(&tree, &store, &mount, mount.root(), "combo").unwrap();
    let control = runtime.control(root).unwrap();
    let mut f = Fixture {
        tree,
        store,
        runtime,
        mount,
        control,
    };
    f.layout();
    f.open();
    assert_eq!(f.collection().results_revision(), Some(0));
    f
}

impl Fixture {
    fn batch(&mut self, revision: i64, page: &[&str], busy: bool, failed: bool) {
        for (name, value) in [
            ("batch", UiValue::I64(revision)),
            ("page", list(page)),
            ("busy", busy.into()),
            ("failed", failed.into()),
        ] {
            let path = self.store.path(name);
            let _ = self.store.set(path, value);
        }
        self.flush();
        self.layout();
    }

    fn parts(&self, part: &'static str) -> Vec<NodeId> {
        self.runtime
            .state(self.control)
            .unwrap()
            .parts()
            .iter()
            .filter(|p| p.owner.part == PartId(part))
            .map(|p| p.node)
            .collect()
    }

    fn query(&mut self, text: &str) {
        let len = self
            .collection()
            .inline_input_value()
            .encode_utf16()
            .count();
        if len > 0 {
            assert!(
                self.tree
                    .set_text_selection_utf16(self.node("search"), [0, len])
            );
        }
        self.event(InputEvent::TextCommit(text.into()));
        self.assert_open_query(text);
    }

    fn collection(&self) -> &fret_base::Collection {
        self.runtime.collection(self.control).unwrap()
    }

    fn proposal(&mut self, keys: &[&str]) -> EditKey {
        let selected = self.store.path("selected");
        self.commit_proposal(
            selected,
            "search",
            ChangeSource::Keyboard,
            list(keys).as_list().unwrap(),
        )
    }

    fn accept_keys(&mut self, key: EditKey, keys: &[&str]) {
        let path = self.store.path("selected");
        let canonical = list(keys);
        assert!(self.store.set(path, canonical.clone()));
        let revision = self.store.revision(path).unwrap();
        assert!(self.receipt(
            key,
            WriteOutcome::Accepted {
                canonical,
                revision
            }
        ));
        self.flush();
        self.layout();
        self.selected(list(keys).as_list().unwrap());
    }

    fn no_actions(&mut self) {
        let actions = self
            .store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(actions.is_empty(), "{actions:?}");
    }

    fn active_chip(&self, label: &str) -> NodeId {
        let chip = self
            .tree
            .semantic_node(self.node("search"))
            .unwrap()
            .active_descendant
            .unwrap();
        assert!(self.parts("chip").contains(&chip));
        assert!(self.tree.is_painted(chip));
        assert_eq!(
            self.tree.semantic_node(chip).unwrap().label.as_deref(),
            Some(label)
        );
        assert_eq!(self.tree.text_content(chip).unwrap().as_str(), label);
        chip
    }
}

#[test]
fn t01_paged_tags_are_not_options_and_remain_keyboard_removable() {
    let mut f = tags(&["A"], &["A"]);
    let mut announcements = f.tree.subscribe_a11y_announcements(f.mount.root());
    f.query("B");
    assert!(announcements.pull(&f.tree).is_empty());
    f.batch(1, &["B"], false, false);
    assert_eq!(
        f.tree
            .semantic_node(f.parts("option")[0])
            .unwrap()
            .size_of_set,
        Some(1)
    );
    assert_eq!(f.tree.state_attr(f.node("combo"), "data-count"), Some("1"));
    let messages = announcements.pull(&f.tree);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "1 result available");
    f.key(KeyCode::Enter);
    let key = f.proposal(&["A", "B"]);
    f.accept_keys(key, &["A", "B"]);
    f.batch(1, &[], false, false);
    assert_eq!(f.tree.state_attr(f.node("combo"), "data-count"), Some("0"));
    assert!(f.parts("option").is_empty());
    assert_eq!(f.parts("chip").len(), 2);
    for (label, keys) in [("Birch", &["A"][..]), ("Alder", &[][..])] {
        f.key(KeyCode::Arrow(NavDirection::Left));
        f.active_chip(label);
        f.key(KeyCode::Delete);
        let key = f.proposal(keys);
        f.accept_keys(key, keys);
        f.assert_open_query("");
    }
    assert!(f.parts("chip").is_empty());
}

#[test]
fn t02_loading_error_retry_block_stale_clicks_create_and_form() {
    let mut f = tags(&[], &[]);
    let mut announcements = f.tree.subscribe_a11y_announcements(f.mount.root());
    assert!(f.tree.is_painted(f.node("empty")));
    f.query("new");
    for (busy, failed) in [(true, false), (false, true), (true, false)] {
        for page in [&["expired"][..], &[][..]] {
            f.batch(1, page, busy, failed);
            assert_eq!(f.tree.is_painted(f.node("loading")), busy);
            assert_eq!(
                f.tree.state_attr(f.node("combo"), "data-error"),
                failed.then_some("true")
            );
            assert!(!f.tree.is_painted(f.node("empty")));
            if let Some(&node) = f.parts("option").first() {
                assert_eq!(
                    f.tree.semantic_node(node).unwrap().actions,
                    SemanticsActions::empty()
                );
                for event in crate::common::click_events(crate::common::center(&f.tree, node)) {
                    f.event(event);
                }
            }
            f.key(KeyCode::Enter);
            f.no_actions();
            f.assert_open_query("new");
            assert!(announcements.pull(&f.tree).is_empty());
        }
    }
    f.batch(1, &[], false, false);
    assert!(f.tree.is_painted(f.node("empty")));
    let messages = announcements.pull(&f.tree);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "0 results available");
    f.flush();
    assert!(announcements.pull(&f.tree).is_empty());
    f.key(KeyCode::Enter);
    let actions = f
        .store
        .publish_frame(&mut f.tree, [])
        .unwrap()
        .into_actions()
        .collect::<Vec<_>>();
    assert!(
        matches!(&actions[..], [UiAction::Trigger{action,..}] if f.store.action_interner().resolve(*action)==Some("tags.create"))
    );
}

#[test]
fn t03_repeated_query_accepts_only_latest_revision() {
    let mut f = tags(&[], &["initial"]);
    let mut announcements = f.tree.subscribe_a11y_announcements(f.mount.root());
    for (revision, text) in [(1, "A"), (2, "B"), (3, "A")] {
        f.query(text);
        assert_eq!(f.collection().query_revision(), revision);
        f.key(KeyCode::Enter);
        f.no_actions();
        assert!(announcements.pull(&f.tree).is_empty());
    }
    f.batch(3, &["current"], false, false);
    assert_eq!(announcements.pull(&f.tree).len(), 1);
    for revision in [1, 2] {
        f.batch(revision, &["stale"], false, false);
        assert_eq!(f.collection().results_revision(), Some(3));
        assert_eq!(f.collection().highlighted_key(), Some("current"));
        f.assert_open_query("A");
        assert!(announcements.pull(&f.tree).is_empty());
    }
    f.key(KeyCode::Enter);
    f.proposal(&["current"]);
}

#[test]
fn t04_ime_commit_and_old_receipt_in_one_frame_do_not_submit_the_form() {
    let mut f = tags(&[], &["A"]);
    f.key(KeyCode::Enter);
    let first = f.proposal(&["A"]);
    let frame = f.runtime.frame_counter();
    f.event(InputEvent::ImePreedit {
        text: "中文".into(),
        selection_utf16: None,
    });
    assert!(f.tree.marked_range_utf16(f.node("search")).is_some());
    f.key(KeyCode::Enter);
    f.no_actions();
    assert_eq!(f.collection().query_revision(), 0);
    f.event(InputEvent::TextCommit("中文".into()));
    assert_eq!(f.collection().query_revision(), 1);
    f.accept_keys(first, &["A"]);
    assert_eq!(f.runtime.frame_counter(), frame);
    f.assert_open_query("中文");
    f.batch(1, &["B"], false, false);
    f.key(KeyCode::Enter);
    f.proposal(&["A", "B"]);
    f.no_actions();
}

#[test]
fn t05_keyed_replacement_reanchors_and_announces_each_settled_batch_once() {
    let mut f = tags(&[], &[]);
    f.runtime
        .set_announcement_formatter(|message| match message {
            CollectionAnnouncement::ResultsAvailable { count } => format!("找到 {count} 项"),
            _ => unreachable!(),
        });
    let mut announcements = f.tree.subscribe_a11y_announcements(f.mount.root());
    f.query("term");
    f.batch(1, &["A", "B"], false, false);
    assert_eq!(announcements.pull(&f.tree).len(), 1);
    f.key(KeyCode::Arrow(NavDirection::Down));
    assert_eq!(f.collection().highlighted_key(), Some("B"));
    for (keys, highlight) in [(["B", "C"], "B"), (["D", "E"], "D")] {
        f.batch(1, &["A", "B"], true, false);
        f.key(KeyCode::Enter);
        f.no_actions();
        assert!(announcements.pull(&f.tree).is_empty());
        f.batch(1, &keys, false, false);
        assert_eq!(f.collection().highlighted_key(), Some(highlight));
        let messages = announcements.pull(&f.tree);
        assert_eq!(messages.len(), 1);
        assert_eq!(messages[0].text, "找到 2 项");
        f.batch(1, &keys, false, false);
        assert!(announcements.pull(&f.tree).is_empty());
    }
    f.key(KeyCode::Enter);
    let selection = f.proposal(&["D"]);
    assert!(f.receipt(
        selection,
        WriteOutcome::Rejected(WriteRejection {
            code: "refresh".into(),
            message: "Choose again".into(),
        })
    ));
    // Same count and revision, no intervening loading transition. A change
    // of keys alone must invalidate the active option and wake the live region.
    f.batch(1, &["F", "G"], false, false);
    assert_eq!(f.collection().highlighted_key(), Some("F"));
    let messages = announcements.pull(&f.tree);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].text, "找到 2 项");
    f.key(KeyCode::Enter);
    f.proposal(&["F"]);
}

#[test]
fn t05_reordered_default_highlight_is_the_key_enter_submits() {
    let mut f = tags(&[], &[]);
    f.query("term");
    f.batch(1, &["A", "B"], false, false);
    assert_eq!(f.collection().highlighted_key(), Some("A"));
    f.batch(1, &["B", "A"], false, false);
    assert_eq!(f.collection().active_index(), Some(1));
    assert_eq!(f.collection().highlighted_key(), Some("A"));
    f.key(KeyCode::Enter);
    f.proposal(&["A"]);
}

#[test]
fn t06_rejected_removal_survives_edit_and_refresh_and_forbidden_chip_is_explained() {
    let mut f = tags(&["X", "A"], &["A"]);
    f.key(KeyCode::Arrow(NavDirection::Left));
    f.active_chip("Alder");
    f.key(KeyCode::Delete);
    let first = f.proposal(&["X"]);
    f.query("B");
    f.batch(1, &["B"], false, false);
    assert!(f.receipt(
        first,
        WriteOutcome::Rejected(WriteRejection {
            code: "denied".into(),
            message: "Try again".into()
        })
    ));
    f.flush();
    f.assert_open_query("B");
    assert!(f.tree.set_text_selection_utf16(f.node("search"), [0, 0]));
    f.key(KeyCode::Arrow(NavDirection::Left));
    f.active_chip("Alder");
    f.key(KeyCode::Arrow(NavDirection::Left));
    let archived = f.active_chip("Archived");
    assert_eq!(
        f.tree
            .semantic_node(archived)
            .unwrap()
            .description
            .as_deref(),
        Some("Access revoked")
    );
    f.key(KeyCode::Delete);
    f.no_actions();
    f.key(KeyCode::Arrow(NavDirection::Right));
    f.active_chip("Alder");
    f.key(KeyCode::Delete);
    let retry = f.proposal(&["X"]);
    assert_ne!(retry, first);
    f.accept_keys(retry, &["X"]);
    f.assert_open_query("B");
}

#[test]
fn versioned_virtual_pages_reject_stale_and_invalid_batches_before_mutation() {
    use fret_base::CollectionItem;
    let mut f = Fixture::new(
        r#"@fret(1)
export component Main() {
    combobox(key: "combo", local_filter: false) {
        text_input(key: "search", w: 140px, h: 24px) as export part input
        col(key: "options", w: 140px, h: 40px) as export part content
    }
}"#,
    );
    let deliver = |f: &mut Fixture, revision, keys: &[&str]| {
        f.runtime.set_collection_results(
            &mut f.tree,
            f.control,
            revision,
            keys.iter()
                .map(|&key| CollectionItem::new(key, key))
                .collect(),
        )
    };
    assert!(deliver(&mut f, 0, &[]));
    f.open();
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    for query in ["A", "B", "A"] {
        f.query(query);
    }
    assert!(f.collection().loading());
    assert!(!deliver(&mut f, 4, &["future"]));
    assert!(!deliver(&mut f, 3, &["dup", "dup"]));
    assert!(f.collection().loading());
    assert!(messages.pull(&f.tree).is_empty());
    assert!(deliver(&mut f, 3, &["current"]));
    assert_eq!(messages.pull(&f.tree).len(), 1);
    for stale in [1, 2] {
        assert!(!deliver(&mut f, stale, &["old"]));
        assert_eq!(f.collection().highlighted_key(), Some("current"));
        f.assert_open_query("A");
    }
    assert!(deliver(&mut f, 3, &["current"]));
    assert!(messages.pull(&f.tree).is_empty());
    let panel = f.node("options");
    let opening = f.tree.opening_id(panel).unwrap();
    let mut observer = f.runtime.observe_overlay_exit(&f.tree, opening).unwrap();
    f.no_actions();
    f.layout();
    f.flush();
    f.tree.clear_dirty();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..16 {
            f.flush();
            assert!(observer.take_completed(&f.tree).is_none());
            assert_eq!(f.collection().query_revision(), 3);
        }
    });
    assert_eq!(allocations.count_total, 0, "{allocations:?}");
}
