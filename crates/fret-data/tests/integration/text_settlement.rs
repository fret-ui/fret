use fret_core::{
    ChangeSource, CommitPolicy, EditMode, EditPhase, FocusMode, InputEvent, KeyCode, KeyStroke,
    NodeId, NodeKind, NodeStyle, PathId, TextSettlementStatus, UiAction, UiTree, WriteBinding,
    text::TextEditConfig,
};
use fret_data::{DataStore, PathOrigin, UiValue};

fn bound(origin: PathOrigin, commit: CommitPolicy) -> (UiTree, DataStore, NodeId, PathId) {
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path_with_origin("draft", origin);
    assert!(store.set(path, "".into()));
    let id = tree.spawn(
        NodeKind::Text(Default::default()),
        NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
    );
    tree.set_text_input(id, Some(TextEditConfig::default()));
    tree.set_write_bindings(id, &[("value".into(), WriteBinding { path, commit })]);
    store.replace_bindings(&tree, id, [("value".into(), path, None)]);
    store.flush(&mut tree);
    assert!(tree.set_focus_in(id, id));
    (tree, store, id, path)
}

fn replace(tree: &mut UiTree, id: NodeId, text: &str) {
    let len = tree.text_edit(id).unwrap().draft().encode_utf16().count();
    assert!(tree.set_text_selection_utf16(id, [0, len]));
    assert!(tree.paste_text(id, text, ChangeSource::Keyboard));
}

fn undo(tree: &mut UiTree, id: NodeId) {
    let stroke = KeyStroke::logical(
        KeyCode::Character("z".into()),
        tree.shortcut_platform().primary_modifiers(),
    );
    assert!(
        tree.dispatch(
            id,
            InputEvent::KeyDown {
                stroke,
                repeat: false
            },
            Default::default()
        )
        .consumed
    );
}

#[test]
fn text_settlement_aba_and_external_same_bytes_have_different_undo_semantics() {
    for origin in [PathOrigin::Local, PathOrigin::Host] {
        let (mut tree, mut store, id, path) = bound(origin, CommitPolicy::Change);
        for text in ["A", "B", "A"] {
            replace(&mut tree, id, text);
            let rev = tree.text_edit(id).unwrap().doc_revision();
            let batch = store.publish_frame(&mut tree, []).unwrap();
            if origin == PathOrigin::Host {
                assert!(store.set(path, text.into()));
                let revision = store.revision(path).unwrap();
                assert!(store.acknowledge_text_edit(
                    &mut tree,
                    &batch.actions()[0].action,
                    Ok((text.into(), revision))
                ));
                store.flush(&mut tree);
            }
            assert_eq!(tree.pending_text_edits(id).len(), 0);
            assert_eq!(tree.accepted_text_revision(id), store.revision(path));
            assert_eq!(tree.text_edit(id).unwrap().doc_revision(), rev);
        }
        undo(&mut tree, id);
        assert_eq!(tree.text_edit(id).unwrap().draft(), "B");
        replace(&mut tree, id, "A");
        assert!(store.set(path, "independent".into()));
        assert!(store.try_set(path, "A".into()).unwrap());
        store.flush(&mut tree);
        assert_eq!(tree.accepted_text_revision(id), store.revision(path));
        assert_eq!(tree.pending_text_edits(id).len(), 0);
        undo(&mut tree, id);
        assert_eq!(tree.text_edit(id).unwrap().draft(), "A");
    }
}

#[test]
fn text_settlement_local_batch_preserves_ime_and_identical_commits() {
    let (mut tree, mut store, id, path) = bound(PathOrigin::Local, CommitPolicy::Change);
    for _ in 0..140 {
        assert!(tree.paste_text(id, "x", ChangeSource::Keyboard));
    }
    assert_eq!(tree.pending_text_edits(id).len(), 140);
    assert!(
        tree.dispatch(
            id,
            InputEvent::ImePreedit {
                text: "字".into(),
                selection_utf16: None
            },
            Default::default()
        )
        .consumed
    );
    let stamp = tree.capture_ime_commit(id).unwrap();
    let batch = store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(batch.settlements().len(), 140);
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    assert_eq!(tree.capture_ime_commit(id), Some(stamp));
    assert!(tree.discard_text_preedit(id, id));
    undo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().draft().len(), 139);
    tree.drain_actions().for_each(drop);
    let before = store.revision(path).unwrap();
    assert!(tree.paste_text(id, "x", ChangeSource::Keyboard));
    store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    assert_eq!(
        tree.last_text_settlement(id).unwrap().2,
        TextSettlementStatus::Applied {
            accepted_rev: before
        }
    );
    assert_eq!(store.revision(path), Some(before));
}

#[test]
fn text_settlement_host_canonical_readback_defers_until_commit_or_escape() {
    for canonical in [true, false] {
        for cancel in [true, false] {
            let (mut tree, mut store, id, path) = bound(PathOrigin::Host, CommitPolicy::Change);
            assert!(tree.paste_text(id, " foo ", ChangeSource::Keyboard));
            let action = store
                .publish_frame(&mut tree, [])
                .unwrap()
                .into_published_actions()
                .remove(0)
                .action;
            assert!(
                tree.dispatch(
                    id,
                    InputEvent::ImePreedit {
                        text: "漢".into(),
                        selection_utf16: None
                    },
                    Default::default()
                )
                .consumed
            );
            let mark = tree.marked_range_utf16(id);
            let epoch = tree.text_ime_epoch(id);
            assert!(store.set(path, "foo".into()));
            let rev = store.revision(path).unwrap();
            let readback = if canonical {
                "foo".into()
            } else {
                UiValue::Null
            };
            assert!(store.acknowledge_text_edit(&mut tree, &action, Ok((readback, rev))));
            assert_eq!(tree.has_deferred_text_update(id), canonical);
            store.flush(&mut tree);
            assert!(tree.has_deferred_text_update(id));
            assert_eq!(tree.text_ime_epoch(id), epoch);
            assert_eq!(tree.marked_range_utf16(id), mark);
            assert_eq!(tree.text_edit(id).unwrap().draft(), " foo 漢");
            let event = if cancel {
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Escape, Default::default()),
                    repeat: false,
                }
            } else {
                InputEvent::TextCommit("漢字".into())
            };
            assert!(tree.dispatch(id, event, Default::default()).consumed);
            assert!(!tree.has_deferred_text_update(id));
            assert_eq!(
                tree.text_edit(id).unwrap().draft(),
                if cancel { "foo" } else { "foo漢字" }
            );
            if !cancel {
                assert!(
                    matches!(tree.pending_actions(),[UiAction::SetPath {mode:EditMode::Absolute(UiValue::Str(text)),phase:EditPhase::Commit,..}] if text.as_ref()=="foo漢字")
                );
            }
        }
    }
}

#[test]
fn text_settlement_deferred_policies_and_session_cancel() {
    for policy in [
        CommitPolicy::Enter,
        CommitPolicy::Blur,
        CommitPolicy::Session,
    ] {
        let (mut tree, mut store, id, path) = bound(PathOrigin::Local, policy);
        assert!(tree.paste_text(id, "value", ChangeSource::Keyboard));
        if policy == CommitPolicy::Enter {
            assert!(
                tree.dispatch(
                    id,
                    InputEvent::KeyDown {
                        stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                        repeat: false
                    },
                    Default::default()
                )
                .consumed
            );
        } else {
            tree.set_text_editing(id, false);
        }
        store.publish_frame(&mut tree, []).unwrap();
        assert_eq!(store.get(path).unwrap().as_str(), Some("value"));
        assert_eq!(tree.accepted_text_revision(id), store.revision(path));
        assert_eq!(tree.pending_text_edits(id).len(), 0);
    }
    let (mut tree, mut store, id, path) = bound(PathOrigin::Local, CommitPolicy::Session);
    assert!(tree.paste_text(id, "live", ChangeSource::Keyboard));
    store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(tree.pending_text_edits(id).len(), 2);
    assert!(tree.cancel_text_editing(id));
    store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    assert_eq!(
        tree.last_text_settlement(id).unwrap().2,
        TextSettlementStatus::Cancelled
    );
    assert_eq!(store.get(path).unwrap().as_str(), Some(""));
}

#[cfg(feature = "source")]
#[test]
fn text_settlement_relay_reaches_local_and_claimed_host_ports() {
    use fret_data::{HostBindableMount, MountSettleContext, SettleBackend, runtime::FretBundle};
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
component Relay(inout? target: String) { text_input(key: "input", value <=>? target using .change) }
export component Main(inout caption: String = state("")) { Relay(target <=>? caption) }
"#,
    )
    .unwrap();
    for host in [true, false] {
        let (mut tree, mut store) = (UiTree::new(), DataStore::new());
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        if host {
            let port = mount.entry_ports()[0].port_id();
            mount.claim_entry_port(&tree, &mut store, port).unwrap();
        }
        let id = tree.find_by_key(mount.root(), "input").unwrap();
        let path = mount.node_write_binding(id, "value").unwrap().path;
        assert!(tree.set_focus_in(mount.root(), id));
        assert!(tree.paste_text(mount.root(), "typed", ChangeSource::Keyboard));
        let batch = store.publish_frame(&mut tree, []).unwrap();
        if host {
            assert!(store.set(path, "canonical".into()));
            let revision = store.revision(path).unwrap();
            let mut called = false;
            MountSettleContext::new(
                &mount,
                &mut tree,
                &mut store,
                |tree, store, action, result| {
                    assert!(store.acknowledge_text_edit(tree, action, result));
                    called = true;
                },
            )
            .acknowledge_port(
                &batch.actions()[0].action,
                Ok(("canonical".into(), revision)),
            );
            assert!(called);
        }
        mount.flush(&mut tree, &mut store).unwrap();
        assert_eq!(
            tree.text_edit(id).unwrap().draft(),
            if host { "canonical" } else { "typed" }
        );
        assert_eq!(tree.pending_text_edits(id).len(), 0);
        assert_eq!(tree.accepted_text_revision(id), store.revision(path));
        assert!(tree.last_text_settlement(id).is_some());
    }
}

#[test]
fn failed_publication_does_not_acknowledge_input_or_publish_provenance() {
    let (mut tree, mut store, id, path) = bound(PathOrigin::Local, CommitPolicy::Change);
    replace(&mut tree, id, "retry");
    let edit = tree.pending_text_edits(id).next().unwrap();
    let before = store.revision(path);
    let failed = store.try_publish_projection_fallible(&mut tree, [], |store| {
        assert_eq!(store.get(path).and_then(UiValue::as_str), Some("retry"));
        Err(fret_data::BlueprintError::new(Default::default(), "abort"))
    });
    assert!(failed.is_err());
    assert_eq!(store.revision(path), before);
    assert_eq!(tree.pending_text_edits(id).next(), Some(edit));
    assert_eq!(tree.last_text_settlement(id), None);
    store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    assert_eq!(tree.last_text_settlement(id).unwrap().1, edit.tx());
    undo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "");
}

#[test]
fn rejected_host_text_cannot_hide_an_authoritative_ingress_write() {
    let (mut tree, mut store, id, path) = bound(PathOrigin::Host, CommitPolicy::Change);
    replace(&mut tree, id, "first");
    let action = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_published_actions()
        .remove(0)
        .action;
    assert!(store.acknowledge_text_edit(
        &mut tree,
        &action,
        Err(fret_data::WriteRejection {
            code: "invalid".into(),
            message: "Invalid draft".into(),
        })
    ));
    assert_eq!(
        tree.last_text_settlement(id).unwrap().2,
        TextSettlementStatus::Rejected
    );
    replace(&mut tree, id, "later");
    let late = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_published_actions()
        .remove(0)
        .action;
    store.enable_ingress().submit(path, "first".into());
    store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(tree.text_edit(id).unwrap().draft(), "first");
    let revision = store.revision(path).unwrap();
    assert!(!store.acknowledge_text_edit(&mut tree, &late, Ok(("later".into(), revision))));
    assert_eq!(tree.accepted_text_revision(id), Some(revision));
    undo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "first");
}

#[cfg(feature = "source")]
#[test]
fn text_settlement_host_record_lens_keeps_scalar_proposal_and_root_revision() {
    use fret_data::{
        HostBindableMount, MountSettleContext, SettleBackend, TargetSlot, runtime::FretBundle,
    };
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
struct Prefs { caption: String, count: Int }
export component Main(inout prefs: Prefs = state({ caption: "", count: 7 })) {
    text_input &input(value <=>? prefs.caption using .change)
}"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let port = mount.entry_ports()[0].port_id();
    let root = mount.claim_entry_port(&tree, &mut store, port).unwrap();
    let id = mount.named_node("input").unwrap();
    let leaf = mount.node_write_binding(id, "value").unwrap().path;
    assert!(tree.set_focus_in(mount.root(), id));
    assert!(tree.paste_text(mount.root(), "typed", ChangeSource::Keyboard));
    let batch = store.publish_frame(&mut tree, []).unwrap();
    let proposal = batch.actions()[0].resolve_write(&tree, &store).unwrap();
    assert!(
        matches!(&proposal, UiAction::SetPath { path, mode: EditMode::Absolute(UiValue::Str(text)), .. } if *path == leaf && text.as_ref() == "typed")
    );
    let mut backend = MountSettleContext::new(
        &mount,
        &mut tree,
        &mut store,
        |tree, store, action, result| assert!(store.acknowledge_text_edit(tree, action, result)),
    );
    let revision = backend
        .write_subpath(
            TargetSlot::EntryPort {
                mount: mount.mount_id(),
                port_id: port,
            },
            &[fret_data::PathStep::Index(0)],
            "trimmed".into(),
        )
        .unwrap();
    backend.acknowledge_port(&proposal, Ok(("trimmed".into(), revision)));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_eq!(tree.accepted_text_revision(id), store.revision(root));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "trimmed");
    assert_eq!(tree.pending_text_edits(id).len(), 0);
}

#[cfg(feature = "source")]
#[test]
fn text_settlement_secret_mount_retires_preedit_on_external_changes_without_public_payloads() {
    use fret_data::{
        PathPrivacy,
        runtime::{BundleMountOptions, FretBundle},
    };
    let bundle = FretBundle::compile_single_module(
        r#"@fret(1)
extern password: String = "auth.password"
export component Vault() { text_input &input(value <=> password using .change, secret: true) }
"#,
    )
    .unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let path = store.path("auth.password");
    assert!(store.set(path, "original-secret".into()));
    assert!(store.set_privacy(path, PathPrivacy::Secret));
    let mut mount = bundle
        .mount(
            "Vault",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_extern_paths(&[path]),
        )
        .unwrap();
    let id = mount.named_node("input").unwrap();
    assert!(tree.secret_text(id));
    assert!(tree.set_focus_in(mount.root(), id));
    assert!(
        tree.dispatch(
            mount.root(),
            InputEvent::ImePreedit {
                text: "文".into(),
                selection_utf16: None
            },
            Default::default()
        )
        .consumed
    );
    let stamp = tree.capture_ime_commit(id).unwrap();
    assert!(store.set_secret_str(path, "replacement-secret"));
    mount.flush(&mut tree, &mut store).unwrap();
    assert_ne!(tree.capture_ime_commit(id), Some(stamp));
    assert!(!tree.has_deferred_text_update(id));
    assert_eq!(tree.accepted_text_revision(id), store.revision(path));
    assert!(!tree.commit_ime_text(mount.root(), stamp, "late", ChangeSource::Keyboard));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "replacement-secret");
    assert!(tree.pending_actions().is_empty());
    assert!(store.public_value(path).is_none());
    assert!(!format!("{:?}", tree.text_edit(id)).contains("replacement-secret"));
}

#[test]
fn projected_row_and_computed_text_use_their_own_revisions() {
    use fret_data::{ValueKey, expr::CompiledExpr};
    let (mut tree, mut store, id, _) = bound(PathOrigin::Local, CommitPolicy::Change);
    let rows = store.path_with_origin("rows", PathOrigin::Local);
    let row = |label: &str| {
        UiValue::from(std::collections::BTreeMap::from([
            ("id".into(), UiValue::I64(1)),
            ("label".into(), label.into()),
        ]))
    };
    assert!(store.set(rows, vec![row("seed")].into()));
    let leaf = store
        .project_row(rows, "id", &ValueKey::I64(1), 0, "label")
        .unwrap();
    tree.set_write_bindings(
        id,
        &[(
            "value".into(),
            WriteBinding {
                path: leaf,
                commit: CommitPolicy::Change,
            },
        )],
    );
    store.replace_bindings(&tree, id, [("value".into(), leaf, None)]);
    let mirror = tree.spawn(NodeKind::Text(Default::default()), NodeStyle::default());
    tree.set_text_input(mirror, Some(TextEditConfig::default()));
    let computed = store.path("computed");
    store
        .replace_computed([(computed, Some(CompiledExpr::Direct(leaf)))])
        .unwrap();
    store.replace_bindings(&tree, mirror, [("value".into(), computed, None)]);
    store.flush(&mut tree);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "seed");
    replace(&mut tree, id, "written");
    store.publish_frame(&mut tree, []).unwrap();
    assert_eq!(tree.pending_text_edits(id).len(), 0);
    assert_eq!(tree.accepted_text_revision(id), store.revision(leaf));
    assert_eq!(tree.text_edit(mirror).unwrap().draft(), "written");
    undo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "seed");
    assert!(store.set_list_item(rows, 0, row("external")));
    store.flush(&mut tree);
    for (node, path) in [(id, leaf), (mirror, computed)] {
        assert_eq!(tree.accepted_text_revision(node), store.revision(path));
        assert_eq!(tree.text_edit(node).unwrap().draft(), "external");
    }
    assert_eq!(tree.pending_text_edits(id).len(), 0);
}

#[test]
fn session_coalesces_live_and_published_receipts_match_exact_sequences() {
    let (mut tree, mut store, id, _) = bound(PathOrigin::Host, CommitPolicy::Session);
    for _ in 0..500 {
        assert!(tree.insert_text(id, id, "x", ChangeSource::Keyboard));
        assert!(tree.pending_text_edits(id).len() <= 2);
    }
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_published_actions();
    let last = actions.last().unwrap();
    assert_eq!(
        last.text_proposal(),
        tree.pending_text_edits(id).next_back()
    );
    assert_ne!(actions[1].text_proposal(), last.text_proposal());
    let accepted = Ok((UiValue::Null, 2));
    assert!(!store.acknowledge_text_edit(&mut tree, &last.action, accepted.clone()));
    assert!(!store.acknowledge_published_text_edit(&mut tree, &actions[1], accepted.clone()));
    assert!(store.acknowledge_published_text_edit(&mut tree, last, accepted.clone()));
    assert!(!store.acknowledge_published_text_edit(&mut tree, last, accepted));
    assert_eq!(tree.pending_text_edits(id).len(), 0);
}

#[test]
fn five_hundred_commits_in_one_input_origin_have_distinct_transactions() {
    for origin in [PathOrigin::Local, PathOrigin::Host] {
        let (mut tree, mut store, id, _) = bound(origin, CommitPolicy::Change);
        tree.with_input_origin(id, fret_core::SeatId::PRIMARY, |tree| {
            for _ in 0..500 {
                assert!(tree.insert_text(id, id, "x", ChangeSource::Keyboard));
            }
        });
        let pending = tree.pending_text_edits(id).collect::<Vec<_>>();
        assert_eq!(
            pending
                .iter()
                .map(|p| p.tx())
                .collect::<std::collections::HashSet<_>>()
                .len(),
            500
        );
        let batch = store.publish_frame(&mut tree, []).unwrap();
        if origin == PathOrigin::Local {
            assert_eq!(batch.settlements().len(), 500);
        } else {
            assert_eq!(batch.actions().len(), 500);
            for (action, p) in batch.actions().iter().zip(pending) {
                assert_eq!(action.text_proposal(), Some(p));
                assert!(store.acknowledge_published_text_edit(
                    &mut tree,
                    action,
                    Ok((UiValue::Null, p.seq().0 + 1))
                ));
            }
        }
        assert_eq!(tree.pending_text_edits(id).len(), 0);
    }
}

#[test]
fn rejected_newer_write_does_not_hide_an_earlier_host_acceptance() {
    let (mut tree, mut store, id, path) = bound(PathOrigin::Host, CommitPolicy::Change);
    replace(&mut tree, id, "A");
    replace(&mut tree, id, "AB");
    let actions = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_published_actions();
    assert!(store.acknowledge_published_text_edit(
        &mut tree,
        &actions[1],
        Err(fret_data::WriteRejection {
            code: "invalid".into(),
            message: "invalid".into()
        })
    ));
    assert!(store.set(path, "a".into()));
    let rev = store.revision(path).unwrap();
    assert!(store.acknowledge_published_text_edit(&mut tree, &actions[0], Ok(("a".into(), rev))));
    store.flush(&mut tree);
    assert_eq!(tree.accepted_text_revision(id), Some(rev));
    assert_eq!(tree.text_edit(id).unwrap().draft(), "AB");
    assert_eq!(tree.pending_text_edits(id).len(), 0);
}

#[test]
fn read_only_source_switch_and_noop_expression_use_independent_clocks() {
    use fret_data::expr::CompiledExpr;
    let (mut tree, mut store, id, path) = bound(PathOrigin::Host, CommitPolicy::Change);
    tree.set_write_bindings(id, &[]);
    for i in 1..=10 {
        assert!(store.set(path, i.to_string().as_str().into()));
    }
    store.flush(&mut tree);
    assert_eq!(tree.accepted_text_revision(id), store.revision(path));
    let low = store.path("low");
    assert!(store.set(low, "low".into()));
    store.replace_bindings(&tree, id, [("value".into(), low, None)]);
    store.flush(&mut tree);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "low");
    assert_eq!(tree.accepted_text_revision(id), store.revision(low));
    tree.set_write_bindings(
        id,
        &[(
            "value".into(),
            WriteBinding {
                path: low,
                commit: CommitPolicy::Change,
            },
        )],
    );
    let dep = store.path("dep");
    assert!(store.set(dep, UiValue::I64(1)));
    let expr = CompiledExpr::interpolate([CompiledExpr::Direct(dep)]);
    store.replace_bindings(&tree, id, [("value".into(), expr, None)]);
    store.flush(&mut tree);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "1");
    replace(&mut tree, id, "edited");
    let action = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_published_actions()
        .remove(0);
    let rev = tree.text_edit(id).unwrap().doc_revision();
    assert!(store.set(dep, "1".into()));
    store.flush(&mut tree);
    assert_eq!(tree.text_edit(id).unwrap().doc_revision(), rev);
    assert!(store.acknowledge_published_text_edit(&mut tree, &action, Ok(("edited".into(), 2))));
    assert_eq!(tree.accepted_text_revision(id), Some(2));
    undo(&mut tree, id);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "1");
}

#[test]
fn projected_host_receipts_use_the_leaf_clock_and_live_address() {
    use fret_data::ValueKey;
    let (mut tree, mut store, id, _) = bound(PathOrigin::Host, CommitPolicy::Change);
    let rows = store.path("rows");
    let row = |text: &str| {
        UiValue::from(std::collections::BTreeMap::from([
            ("id".into(), UiValue::I64(1)),
            ("label".into(), text.into()),
        ]))
    };
    for i in 0..20 {
        assert!(store.set(rows, vec![row(&i.to_string())].into()));
    }
    let path = store
        .project_row(rows, "id", &ValueKey::I64(1), 0, "label")
        .unwrap();
    assert!(store.set_list_item(rows, 0, row("seed")));
    tree.set_write_bindings(
        id,
        &[(
            "value".into(),
            WriteBinding {
                path,
                commit: CommitPolicy::Change,
            },
        )],
    );
    store.replace_bindings(&tree, id, [("value".into(), path, None)]);
    store.flush(&mut tree);
    replace(&mut tree, id, "typed");
    let published = store
        .publish_frame(&mut tree, [])
        .unwrap()
        .into_published_actions()
        .remove(0);
    assert!(
        matches!(published.writer,Some(fret_data::WriterAuthority::ProjectedHostPath{local,host}) if local==path && host==rows)
    );
    assert!(
        matches!(published.resolve_write(&tree,&store),Some(UiAction::SetPath{path:local,..}) if local==path)
    );
    let mut unrelated = published.clone();
    if let UiAction::SetPath { source, .. } = &mut unrelated.action {
        *source = tree.spawn(NodeKind::Box, Default::default());
    }
    assert!(unrelated.resolve_write(&tree, &store).is_none());
    assert!(store.set_list_item(rows, 0, row("typed")));
    let root_revision = store.revision(rows).unwrap();
    assert!(root_revision >= 20 && root_revision > store.revision(path).unwrap());
    assert!(store.acknowledge_published_text_edit(
        &mut tree,
        &published,
        Ok(("typed".into(), root_revision))
    ));
    assert_eq!(tree.accepted_text_revision(id), store.revision(path));
    assert!(store.set_list_item(rows, 0, row("later")));
    store.flush(&mut tree);
    assert_eq!(tree.text_edit(id).unwrap().draft(), "later");
    tree.retire_occupant(id).unwrap();
    assert!(published.resolve_write(&tree, &store).is_none());
}
