use super::*;
use fret_base::{CollectionAnnouncement, PartId};
use fret_core::NavDirection;

const TAGS: &str = r#"@fret(1)
struct Tag { id: String; label: String; removable: Bool; reason: String }
extern readonly metadata: List<Tag>
struct Candidate { id: String; label: String; disabled: Bool }
extern readonly page: List<Candidate>
extern readonly batch: Int?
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
                row {
                    text(tag, item_key: tag, w: 50px, h: 24px) @wire(headless::Combobox::Chip) as export part chip
                    row(item_key: tag, hit: .opaque, w: 16px, h: 24px) @wire(headless::Combobox::ChipRemove) as export part chip_remove
                }
            }
            text_input(key: "search", w: 150px, h: 24px) @wire(headless::Combobox::Input) as export part input
        }
        col(key: "options", w: 230px) @wire(headless::Combobox::Content) as export part content {
            for item in page key item.id {
                text(item.label, item_key: item.id, disabled: item.disabled, selectable: false, hit: .opaque, w: 140px, h: 24px) @wire(headless::Combobox::Option) as export part option
            }
            text("Empty", key: "empty") @wire(headless::Combobox::Empty) as export part empty
            text("Loading", key: "loading") @wire(headless::Combobox::Loading) as export part loading
        }
    }
}
export component Main() {
    form {
        on submit => emit submit_form()
        field {
            row @wire(headless::Field::Input) as export part input {
                TagInput
            }
        }
        button(w: 24px, h: 24px) @wire(headless::Form::Trigger) as export part trigger
    }
}
"#;

fn list(values: &[&str]) -> UiValue {
    UiValue::List(values.iter().copied().map(UiValue::from).collect())
}

fn candidate(id: &str, label: &str, disabled: bool) -> UiValue {
    UiValue::Object(std::sync::Arc::new(
        [
            ("id".into(), id.into()),
            ("label".into(), label.into()),
            ("disabled".into(), disabled.into()),
        ]
        .into(),
    ))
}

fn candidates(keys: &[&str]) -> UiValue {
    UiValue::List(keys.iter().map(|key| candidate(key, key, false)).collect())
}

fn tags(selected: &[&str], page: &[&str]) -> Fixture {
    let mut store = DataStore::new();
    let metadata = metadata(&[
        ("B", "Birch", true, ""),
        ("A", "Alder", true, ""),
        ("X", "Archived", false, "Access revoked"),
    ]);
    for (name, value) in [
        ("metadata", metadata),
        ("selected", list(selected)),
        ("page", candidates(page)),
        ("batch", UiValue::I64(0)),
        ("busy", false.into()),
        ("failed", false.into()),
    ] {
        let path = store.path(name);
        assert!(store.set(path, value));
    }
    mount_tags(store)
}

fn metadata(records: &[(&str, &str, bool, &str)]) -> UiValue {
    UiValue::List(
        records
            .iter()
            .copied()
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
    )
}

fn mount_tags(store: DataStore) -> Fixture {
    mount_tag_source(store, TAGS)
}

fn mount_tag_source(mut store: DataStore, source: &str) -> Fixture {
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
            ("main.fret".to_owned(), source.as_bytes().to_vec()),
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
            ("page", candidates(page)),
            ("busy", busy.into()),
            ("failed", failed.into()),
        ] {
            let path = self.store.path(name);
            let _ = self.store.set(path, value);
        }
        self.flush();
        self.layout();
    }

    fn set_data(&mut self, name: &str, value: UiValue) {
        let path = self.store.path(name);
        assert!(self.store.set(path, value), "{name}");
    }

    fn active_option(&self, label: &str) -> NodeId {
        let node = self
            .tree
            .semantic_node(self.node("search"))
            .unwrap()
            .active_descendant
            .unwrap();
        assert!(self.parts("option").contains(&node));
        assert!(self.tree.is_painted(node));
        assert_eq!(self.tree.text_content(node).unwrap().as_str(), label);
        let semantic = self.tree.semantic_node(node).unwrap();
        assert_eq!(semantic.label.as_deref(), Some(label));
        assert!(semantic.actions.contains(SemanticsActions::ACTIVATE));
        node
    }

    fn assert_guarded(&mut self) {
        assert!(self.collection().loading());
        assert!(self.tree.is_painted(self.node("loading")));
        assert!(
            self.parts("option")
                .iter()
                .all(|&node| !self.tree.is_painted(node))
        );
        assert_eq!(
            self.tree
                .semantic_node(self.node("search"))
                .unwrap()
                .active_descendant,
            None
        );
        self.key(KeyCode::Enter);
        self.no_actions();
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

    fn single_action(&mut self, name: &str) {
        let actions = self
            .store
            .publish_frame(&mut self.tree, [])
            .unwrap()
            .into_actions()
            .collect::<Vec<_>>();
        assert!(
            matches!(&actions[..], [UiAction::Trigger { action, .. }] if self.store.action_interner().resolve(*action) == Some(name)),
            "{actions:?}"
        );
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
fn remote_create_excludes_off_page_chip_keys_and_rechecks_metadata() {
    let source = TAGS
        .replace(
            "selected_items: metadata",
            "creatable: true, selected_items: metadata",
        )
        .replace(
            "for item in page",
            r#"row(key: "create", w: 140px, h: 24px) @wire(headless::Combobox::CreateOption) as export part create_option {
                text("") @wire(headless::Combobox::CreateLabel) as export part create_label
            }
            for item in page"#,
        );
    for page in [&["Maple"][..], &[][..]] {
        let mut store = DataStore::new();
        for (name, value) in [
            ("selected", list(&["tag-a"])),
            ("metadata", metadata(&[("tag-a", "Alder", true, "")])),
            ("page", candidates(page)),
            ("batch", UiValue::I64(0)),
            ("busy", false.into()),
            ("failed", false.into()),
        ] {
            let path = store.path(name);
            assert!(store.set(path, value));
        }
        let mut f = mount_tag_source(store, &source);
        let create = f.node("create");
        for (revision, query) in [(1, "TAG-A"), (2, " alder "), (3, "Birch")] {
            f.query(query);
            f.batch(revision, page, false, false);
            assert_eq!(f.tree.is_painted(create), query == "Birch");
        }
        f.key(KeyCode::End);
        f.set_data("metadata", metadata(&[("tag-a", "Birch", true, "")]));
        f.flush();
        assert!(!f.tree.is_painted(create));
        if page.is_empty() {
            f.key(KeyCode::Enter);
            let create = f.store.action_interner_mut().intern("tags.create");
            assert!(f.store.publish_frame(&mut f.tree, []).unwrap().into_actions().all(|action| !matches!(action, UiAction::Trigger { action, .. } if action == create)));
        }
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
            let messages = announcements.pull(&f.tree);
            let search = f.tree.semantic_node(f.node("search")).unwrap();
            assert_eq!(
                search.description.as_deref(),
                failed.then_some("Failed to load results")
            );
            assert_eq!(
                search.properties.as_ref().and_then(|p| p.busy),
                busy.then_some(true)
            );
            if failed && !page.is_empty() {
                assert_eq!(messages.len(), 1);
                assert_eq!(messages[0].text, "Failed to load results");
            } else {
                assert!(messages.is_empty());
            }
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
    let current = f.active_option("current");
    let point = crate::common::center(&f.tree, current);
    f.set_data("batch", UiValue::I64(1));
    f.set_data(
        "page",
        UiValue::List([candidate("current", "Forged", true)].into()),
    );
    f.flush();
    f.layout();
    assert_eq!(f.parts("option"), [current]);
    f.assert_guarded();
    for revision in [1, 2] {
        f.batch(revision, &["stale"], false, false);
        f.assert_guarded();
        for event in crate::common::click_events(point) {
            f.event(event);
        }
        f.no_actions();
        assert_eq!(f.collection().results_revision(), Some(3));
        assert_eq!(f.collection().highlighted_key(), Some("current"));
        f.assert_open_query("A");
        assert!(announcements.pull(&f.tree).is_empty());
    }
    f.batch(3, &["current"], false, false);
    f.active_option("current");
    assert!(announcements.pull(&f.tree).is_empty());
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
            CollectionAnnouncement::ResultsAvailable { count, .. } => format!("找到 {count} 项"),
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
        text_input(key: "search", w: 140px, h: 24px) @wire(headless::Combobox::Input) as export part input
        col(key: "options", w: 140px, h: 40px) @wire(headless::Combobox::Content) as export part content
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

#[test]
fn t03_query_reset_retires_the_revision_on_selection_and_close() {
    for select in [true, false] {
        let mut f = tags(&[], &["initial"]);
        f.query("B");
        f.batch(1, &["B"], false, false);
        if select {
            f.key(KeyCode::Enter);
            let edit = f.proposal(&["B"]);
            f.accept_keys(edit, &["B"]);
        } else {
            f.key(KeyCode::Escape);
            let attempt = f.tree.drain_dismiss_attempts().next().unwrap();
            assert!(
                f.runtime
                    .dismiss_attempt(&mut f.tree, &mut f.store, attempt)
            );
            assert!(!f.collection().open_state(&f.tree).presented);
            f.open();
        }
        f.assert_open_query("");
        assert_eq!(f.collection().query_revision(), 2);
        f.batch(1, &["obsolete"], false, false);
        f.assert_guarded();
        f.batch(2, &["fresh"], false, false);
        f.active_option("fresh");
    }
}

#[test]
fn t03_missing_invalid_and_early_tokens_cannot_be_revalidated_by_a_prop_refresh() {
    let mut f = tags(&[], &[]);
    f.query("A");
    f.batch(2, &["future"], false, false);
    f.assert_guarded();
    f.query("B");
    f.set_data("metadata", list(&[]));
    f.flush();
    f.layout();
    assert_eq!(f.collection().results_revision(), Some(0));
    f.assert_guarded();
    f.batch(2, &["actual"], false, false);
    f.active_option("actual");
    f.query("C");
    f.batch(3, &["current"], false, false);
    f.active_option("current");
    for invalid in [UiValue::Null, UiValue::I64(-1)] {
        f.set_data("batch", invalid);
        f.set_data("page", candidates(&["untrusted"]));
        f.flush();
        f.layout();
        assert_eq!(f.collection().results_revision(), Some(3));
        assert_eq!(f.collection().highlighted_key(), Some("current"));
        f.assert_guarded();
        f.batch(3, &["current"], false, false);
        f.active_option("current");
    }
}

#[test]
fn t04_dispatch_enter_is_single_shot_across_chip_ime_repeat_and_form() {
    for code in [KeyCode::Enter, KeyCode::NumpadEnter] {
        let press = |f: &mut Fixture, shift, repeat| {
            let stroke = KeyStroke::logical(
                code.clone(),
                fret_core::Modifiers {
                    shift,
                    ..Default::default()
                },
            );
            f.event(InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat,
            });
            f.event(InputEvent::KeyUp { stroke });
        };
        let mut f = tags(&["A"], &["B"]);
        f.key(KeyCode::Arrow(NavDirection::Left));
        for (shift, repeat) in [(true, false), (false, false), (false, true)] {
            press(&mut f, shift, repeat);
            f.active_chip("Alder");
            f.no_actions();
        }
        f.key(KeyCode::Arrow(NavDirection::Right));
        press(&mut f, false, true);
        f.no_actions();
        press(&mut f, false, false);
        f.proposal(&["A", "B"]);
        f.no_actions();

        let mut f = tags(&[], &[]);
        press(&mut f, false, false);
        f.single_action("tags.submit");
        f.event(InputEvent::ImePreedit {
            text: "文".into(),
            selection_utf16: None,
        });
        press(&mut f, false, false);
        f.no_actions();
        f.event(InputEvent::TextCommit("文".into()));
        for (busy, failed) in [(true, false), (false, true)] {
            f.batch(1, &[], busy, failed);
            press(&mut f, false, false);
            f.no_actions();
        }
        f.batch(1, &[], false, false);
        press(&mut f, false, true);
        f.no_actions();
        press(&mut f, false, false);
        f.single_action("tags.create");
    }
}

#[test]
fn t05_empty_intermediate_pages_restore_the_last_settled_key_and_deduplicate() {
    let mut f = tags(&[], &[]);
    f.runtime
        .set_announcement_formatter(|message| match message {
            CollectionAnnouncement::LoadFailed => "加载失败".into(),
            CollectionAnnouncement::ResultsAvailable { count, .. } => format!("找到 {count} 项"),
            _ => unreachable!(),
        });
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    f.query("search");
    f.batch(1, &["A", "B"], false, false);
    assert_eq!(messages.pull(&f.tree).len(), 1);
    f.key(KeyCode::Arrow(NavDirection::Down));
    f.active_option("B");
    for (busy, error) in [(true, false), (false, true)] {
        f.batch(1, &[], busy, error);
        assert_eq!(
            f.tree
                .semantic_node(f.node("search"))
                .unwrap()
                .active_descendant,
            None
        );
        f.key(KeyCode::Enter);
        f.no_actions();
        let updates = messages.pull(&f.tree);
        assert_eq!(updates.len(), usize::from(error));
        if error {
            assert_eq!(updates[0].text, "加载失败");
            assert_eq!(
                f.tree
                    .semantic_node(f.node("search"))
                    .unwrap()
                    .description
                    .as_deref(),
                Some("加载失败")
            );
        }
        f.batch(1, &["A", "B"], false, false);
        assert!(messages.pull(&f.tree).is_empty());
        f.active_option("B");
    }
    f.batch(1, &[], true, false);
    f.batch(1, &["C", "B"], false, false);
    assert_eq!(messages.pull(&f.tree).len(), 1);
    assert_eq!(f.collection().highlighted_key(), Some("B"));
    f.active_option("B");
    f.key(KeyCode::Enter);
    f.proposal(&["B"]);
}

#[test]
fn declarative_metadata_idle_flushes_allocate_nothing() {
    let mut f = tags(&["X", "A"], &["B"]);
    for (busy, error) in [(false, false), (true, false), (false, true), (false, false)] {
        f.batch(0, &["B"], busy, error);
        assert_eq!(f.collection().loading(), busy);
        assert_eq!(f.collection().results_error(), error);
        f.tree.clear_dirty();
        let allocations = allocation_counter::measure(|| {
            for _ in 0..16 {
                f.flush();
            }
        });
        assert_eq!(allocations.count_total, 0, "{busy} {error} {allocations:?}");
    }
}

#[test]
fn t06_withdrawn_metadata_resets_text_without_granting_removal() {
    let mut f = tags(&["X", "A", "deleted"], &["X"]);
    for (records, label, locked) in [
        (None, "Archived", true),
        (Some(metadata(&[])), "X", true),
        (
            Some(metadata(&[("X", "Restored", true, "")])),
            "Restored",
            false,
        ),
    ] {
        if let Some(records) = records {
            f.set_data("metadata", records);
            f.flush();
            f.layout();
        }
        let chip = f.parts("chip")[0];
        let remove = f.parts("chip_remove")[0];
        let option = f.parts("option")[0];
        assert_eq!(f.tree.text_content(chip).unwrap().as_str(), label);
        let semantics = f.tree.semantic_node(chip).unwrap();
        assert_eq!(semantics.label.as_deref(), Some(label));
        assert_eq!(
            semantics.description.as_deref(),
            locked.then_some("Access revoked")
        );
        for node in [remove, option] {
            let semantics = f.tree.semantic_node(node).unwrap();
            assert_eq!(
                semantics.actions.contains(SemanticsActions::ACTIVATE),
                !locked
            );
            assert_eq!(semantics.flags.contains(SemanticsFlags::DISABLED), locked);
            if locked {
                for event in crate::common::click_events(crate::common::center(&f.tree, node)) {
                    f.event(event);
                }
                f.no_actions();
            }
        }
        if label == "X" {
            for text in ["deleted", "A", "X"] {
                f.key(KeyCode::Arrow(NavDirection::Left));
                f.active_chip(text);
            }
            f.key(KeyCode::Delete);
            f.no_actions();
        }
    }
    for (label, remaining) in [
        ("Restored", &["A", "deleted"][..]),
        ("deleted", &["A"][..]),
        ("A", &[][..]),
    ] {
        if label != "Restored" {
            f.key(KeyCode::Arrow(NavDirection::Left));
        }
        f.active_chip(label);
        f.key(KeyCode::Delete);
        let edit = f.proposal(remaining);
        f.accept_keys(edit, remaining);
    }
}

#[test]
fn t05_unversioned_open_page_replacement_announces_once_without_a_query() {
    let mut f = Fixture::new(
        r#"@fret(1)
export component Main() {
    combobox(key: "combo") {
        text_input(key: "search", w: 140px, h: 24px) @wire(headless::Combobox::Input) as export part input
        col(key: "options", w: 140px, h: 40px) @wire(headless::Combobox::Content) as export part content
    }
}"#,
    );
    f.open();
    let mut messages = f.tree.subscribe_a11y_announcements(f.mount.root());
    for (keys, count) in [(["A", "B"], 1), (["A", "B"], 0), (["B", "A"], 1)] {
        assert!(
            f.runtime.set_collection_items(
                &mut f.tree,
                f.control,
                keys.into_iter()
                    .map(|key| fret_base::CollectionItem::new(key, key))
                    .collect()
            )
        );
        assert_eq!(messages.pull(&f.tree).len(), count);
    }
}

#[test]
fn autocomplete_exit_rechecks_deferred_page_after_reset() {
    let mut f = Fixture::new(
        r#"@fret(1)
export component Main() {
    autocomplete(key: "combo") {
        text_input(key: "search", w: 140px, h: 24px) @wire(headless::Autocomplete::Input) as export part input
        col(key: "options", w: 140px, h: 40px) @wire(headless::Autocomplete::Content) as export part content
    }
}"#,
    );
    let deliver = |f: &mut Fixture, revision, key: &str| {
        f.runtime.set_collection_results(
            &mut f.tree,
            f.control,
            revision,
            vec![fret_base::CollectionItem::new(key, key)],
        )
    };
    assert!(deliver(&mut f, 0, "initial"));
    f.open();
    f.query("B");
    assert!(deliver(&mut f, 1, "Birch"));
    let popup = f.node("options");
    f.tree.set_exit_transition(popup, true);
    f.key(KeyCode::Escape);
    let attempt = f.tree.drain_dismiss_attempts().next().unwrap();
    assert!(
        f.runtime
            .dismiss_attempt(&mut f.tree, &mut f.store, attempt)
    );
    assert!(f.tree.pseudo_state(popup).contains(PseudoState::EXITING));
    assert!(deliver(&mut f, 1, "Bogus"));
    f.open();
    assert_eq!(f.collection().filter_query(), "");
    assert_eq!(f.collection().query_revision(), 2);
    assert!(f.collection().loading());
    assert!(!deliver(&mut f, 1, "obsolete"));
    assert!(deliver(&mut f, 2, "current"));
    assert_eq!(f.collection().highlighted_key(), Some("current"));
}

#[path = "remote_ime.rs"]
mod remote_ime;
