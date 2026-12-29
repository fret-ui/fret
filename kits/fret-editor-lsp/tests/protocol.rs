//! Deterministic protocol peer, with no transport or server dependency.
#![forbid(unsafe_code)]
use fret_editor_core::{
    ChangeSet, DocumentKey, EditOrigin, EditorStore, SettlementMode, StoreDelta, StyleClass,
    TextEdit, Transaction, TransactionOutcome,
};
use fret_editor_lsp::{
    LspCapability::*,
    ls_types::{Uri, WorkspaceEdit},
    *,
};
use serde_json::{Value, from_value, json};
fn range(a: u32, b: u32) -> Value {
    json!({"start":{"line":0,"character":a},"end":{"line":0,"character":b}})
}
fn insert(store: &mut EditorStore, key: DocumentKey, s: &str) -> StoreDelta {
    let len = store.document(key).unwrap().rope().len_bytes();
    let c = ChangeSet::from_edits(len, [TextEdit::insert(0, s)]).unwrap();
    let TransactionOutcome::Committed(d) = store
        .dispatch_transaction(key, None, Transaction::new(c, EditOrigin::UserInput, 0))
        .unwrap()
    else {
        panic!()
    };
    d
}
struct Peer {
    client: LspClientState,
    store: EditorStore,
    uri: Uri,
    key: DocumentKey,
}
impl Peer {
    fn new(caps: Value) -> Self {
        Self::with_text(caps, "😀abc")
    }
    fn with_text(caps: Value, text: &str) -> Self {
        Self::with_config(caps, text, LspClientConfig::default())
    }
    fn with_config(mut caps: Value, text: &str, limits: LspClientConfig) -> Self {
        if caps.get("textDocumentSync").is_none() {
            caps["textDocumentSync"] = json!(2);
        }
        let mut store = EditorStore::new();
        let key = store.open_document(text, SettlementMode::Standalone);
        let mut p = Self {
            client: LspClientState::with_config(limits),
            store,
            uri: "file:///one.fret".parse().unwrap(),
            key,
        };
        p.client.initialize(None).unwrap();
        assert!(matches!(
            p.reply(JsonRpcId::Number(1), json!({"capabilities":caps})),
            LspEvent::Initialized
        ));
        p.client
            .did_open(&p.store, p.uri.clone(), key, "fret")
            .unwrap();
        assert_eq!(p.client.take_outbound().len(), 3);
        p
    }
    fn reply(&mut self, id: JsonRpcId, result: Value) -> LspEvent {
        self.client
            .receive(
                &self.store,
                self.client.connection_gen(),
                from_value(json!({"jsonrpc":"2.0","id":id,"result":result})).unwrap(),
            )
            .unwrap()
            .unwrap()
    }
    fn request(&mut self, c: LspCapability) -> JsonRpcId {
        let params = if c == Completion {
            json!({"position":{"line":0,"character":3}})
        } else {
            json!({})
        };
        self.client.request(&self.uri, c, params).unwrap()
    }
    fn doc(&self) -> &OpenDocument {
        self.client.document(&self.uri).unwrap()
    }
    fn edit(&mut self) {
        let d = insert(&mut self.store, self.key, "x");
        self.client.did_change(&self.store, &self.uri, &d).unwrap();
    }
    fn lenses(&mut self, id: JsonRpcId, title: &str) -> LspEvent {
        self.reply(
            id,
            json!([{"range":range(2,3),"command":{"title":title,"command":"show.refs"}}]),
        )
    }
}
#[test]
fn forbidden_requests_emit_nothing() {
    let mut p = Peer::new(
        json!({"hoverProvider":false,"semanticTokensProvider":{"full":true,"legend":{"tokenTypes":[],"tokenModifiers":[]}}}),
    );
    for c in [
        CodeLens,
        SemanticTokensDelta,
        Hover,
        PrepareRename,
        Diagnostics,
    ] {
        assert!(
            matches!(p.client.request(&p.uri,c,json!({})),Err(LspClientError::UnsupportedCapability(x)) if x==c)
        );
    }
    assert!(p.client.take_outbound().is_empty());
}
#[test]
fn raw_deltas_are_atomic_even_with_subtuple_edits() {
    use SemanticDeltaOutcome::*;
    let mut b = SemanticTokenBuffer::default();
    let rope = core::Rope::from_text("😀abc");
    let legend =
        from_value(json!({"tokenTypes":["class","keyword"],"tokenModifiers":["declaration"]}))
            .unwrap();
    let original = vec![0, 2, 1, 0, 0, 0, 1, 1, 0, 1];
    assert_eq!(
        b.apply_full(Some("a".into()), original.clone(), 1, &rope, &legend),
        Applied
    );
    for (id, edits) in [
        ("wrong", json!([])),
        ("a", json!([{"start":10,"deleteCount":1}])),
        ("a", json!([{"start":2,"deleteCount":1}])),
        (
            "a",
            json!([{"start":1,"deleteCount":5},{"start":3,"deleteCount":5}]),
        ),
        ("a", json!([{"start":4294967295u32,"deleteCount":2}])),
    ] {
        assert_eq!(
            b.apply_delta(
                Some(id),
                from_value(json!({"resultId":"bad","edits":edits})).unwrap(),
                2,
                &rope,
                &legend
            ),
            FallbackToFull
        );
        assert_eq!(b.raw_data(), original);
        assert_eq!(b.result_id(), Some("a"));
        assert_eq!(b.base_revision(), 1);
    }
    assert_eq!(
        b.apply_full(
            None,
            vec![0; SemanticTokenBuffer::MAX_VALUES + 5],
            2,
            &rope,
            &legend
        ),
        FallbackToFull
    );
    assert_eq!(b.raw_data(), original);
    assert_eq!(
        b.apply_delta(
            Some("a"),
            from_value(json!({"resultId":"b","data":[0,0,2,1,0]})).unwrap(),
            2,
            &rope,
            &legend
        ),
        Applied
    );
    assert_eq!(b.raw_data(), [0, 0, 2, 1, 0]);
}
#[test]
fn full_range_delta_and_recovery_share_only_the_full_baseline() {
    let mut p = Peer::new(
        json!({"semanticTokensProvider":{"legend":{"tokenTypes":["class","string"],"tokenModifiers":["declaration"]},"range":true,"full":{"delta":true}}}),
    );
    let full = json!({"resultId":"a","data":[0,2,1,0,0,0,1,1,0,1]});
    let id = p.request(SemanticTokensFull);
    let LspEvent::Response(_, r) = p.reply(id, full.clone()) else {
        panic!()
    };
    let LspResult::Highlights(s) = *r else {
        panic!()
    };
    assert_eq!(s[0].span.range(), 4..5);
    assert_eq!(s[1].span.range(), 5..6);
    assert_eq!(s[0].span.style, StyleClass::PaintOnly);
    assert_eq!(s[1].span.style, StyleClass::MetricAffecting);
    let id = p.request(SemanticTokensRange);
    p.reply(id, json!({"data":[]}));
    assert_eq!(p.doc().semantic_tokens().result_id(), Some("a"));
    let id = p.client.request_semantic_tokens_delta(&p.uri).unwrap();
    let messages = p.client.take_outbound();
    let JsonRpcMessage::Request(req) = messages.last().unwrap() else {
        panic!()
    };
    assert_eq!(req.params.as_ref().unwrap()["previousResultId"], "a");
    assert!(matches!(p.reply(id,json!({"resultId":"b","edits":[{"start":8,"deleteCount":1,"data":[1]},{"start":3,"deleteCount":1,"data":[1]}]})),LspEvent::Response(..)));
    assert_eq!(
        p.doc().semantic_tokens().raw_data(),
        [0, 2, 1, 1, 0, 0, 1, 1, 1, 1]
    );
    let id = p.request(SemanticTokensDelta);
    assert!(matches!(
        p.reply(id, json!({"edits":[{"start":100,"deleteCount":1}]})),
        LspEvent::ResyncRequired {
            reason: ResyncReason::FallbackToFull,
            capability: SemanticTokensFull,
            ..
        }
    ));
    assert!(p.doc().needs_resync(SemanticTokensDelta));
    assert_eq!(p.doc().semantic_tokens().result_id(), Some("b"));
    let id = p.request(SemanticTokensFull);
    p.reply(id, full);
    assert!(!p.doc().needs_resync(SemanticTokensFull));
}
#[test]
fn snapshot_coordinates_order_and_incarnation_fences() {
    let mut p = Peer::new(
        json!({"codeLensProvider":{},"textDocumentSync":2,"renameProvider":true,"codeActionProvider":true}),
    );
    let first = p.request(CodeLens);
    let second = p.request(CodeLens);
    let rename = p.request(Rename);
    let fix = p.request(CodeAction);
    p.edit();
    assert!(matches!(p.lenses(second, "new"), LspEvent::Response(..)));
    assert!(matches!(
        p.lenses(first, "old"),
        LspEvent::DiscardedStale { .. }
    ));
    let lens = &p.doc().lenses()[0];
    assert_eq!(lens.range, 5..6);
    assert_eq!(lens.command.as_ref().unwrap().title, "new");
    for id in [rename, fix] {
        assert!(matches!(p.reply(id, Value::Null), LspEvent::StaleEdit(_)));
    }
    let id = p.request(CodeLens);
    p.client.invalidate_provider(&p.uri);
    assert!(matches!(
        p.lenses(id, "old"),
        LspEvent::DiscardedStale { .. }
    ));
    let id = p.request(CodeLens);
    p.client.did_close(&p.uri).unwrap();
    p.client
        .did_open(&p.store, p.uri.clone(), p.key, "fret")
        .unwrap();
    assert!(matches!(
        p.lenses(id, "old"),
        LspEvent::DiscardedStale { .. }
    ));
    assert!(p.doc().lenses().is_empty());
    let id = p.request(CodeLens);
    p.client.initialize(None).unwrap();
    assert!(matches!(
        p.lenses(id, "old"),
        LspEvent::DiscardedStale { .. }
    ));
}
#[test]
fn evicted_request_resyncs_at_revision_six() {
    let mut p = Peer::new(json!({"codeLensProvider":{},"textDocumentSync":2}));
    p.store.set_revision_limits(p.key, 2, 4096).unwrap();
    p.edit();
    assert_eq!(p.doc().revision(), 1);
    let id = p.request(CodeLens);
    for _ in 0..5 {
        p.edit();
    }
    assert_eq!(p.doc().revision(), 6);
    assert!(
        matches!(p.lenses(id,"expired"),LspEvent::ResyncRequired{uri,doc_key,capability:CodeLens,reason:ResyncReason::RevisionEvicted} if uri==p.uri && doc_key==p.key)
    );
    assert!(p.doc().needs_resync(CodeLens));
    assert!(p.doc().lenses().is_empty());
    let id = p.request(CodeLens);
    assert!(matches!(p.lenses(id,"fresh"),LspEvent::Response(ctx,_) if ctx.revision()==6));
    assert!(!p.doc().needs_resync(CodeLens));
    assert_eq!(p.doc().lenses()[0].range, 2..3);
}
#[test]
fn diagnostics_arriving_between_commit_and_sync_are_mapped_once() {
    let mut p = Peer::new(json!({"textDocumentSync":2}));
    let delta = insert(&mut p.store, p.key, "x");
    let msg:JsonRpcMessage=from_value(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":p.uri,"version":1,"diagnostics":[{"range":range(2,2),"message":"issue"}]}})).unwrap();
    assert!(matches!(
        p.client
            .receive(&p.store, p.client.connection_gen(), msg.clone())
            .unwrap(),
        Some(LspEvent::Diagnostics(_))
    ));
    assert_eq!(p.doc().diagnostics().entries()[0].range, 5..5);
    p.client.did_change(&p.store, &p.uri, &delta).unwrap();
    assert_eq!(p.doc().diagnostics().entries()[0].range, 5..5);
    assert!(
        p.client
            .receive(&p.store, p.client.connection_gen(), msg)
            .unwrap()
            .is_none()
    );
}
#[test]
fn workspace_versions_revisions_and_host_rejections_rollback_every_file() {
    use WorkspaceEditError::*;
    for mode in [SettlementMode::Standalone, SettlementMode::HostSettled] {
        let mut p = Peer::new(json!({"textDocumentSync":2}));
        let other: Uri = "file:///two.fret".parse().unwrap();
        let k = p.store.open_document("xyz", mode);
        p.client
            .did_open(&p.store, other.clone(), k, "fret")
            .unwrap();
        let doc = |uri: &Uri, version: i32, a: u32| json!({"textDocument":{"uri":uri,"version":version},"edits":[{"range":range(a,a+1),"newText":"!"}]});
        let plan = |v| {
            from_value::<WorkspaceEdit>(
                json!({"documentChanges":[doc(&p.uri,1,2),doc(&other,v,0)]}),
            )
            .unwrap()
        };
        assert!(
            matches!(p.client.apply_workspace_edit(&mut p.store,&plan(2)),Err(VersionMismatch(u)) if u==other)
        );
        let resource =
            from_value(json!({"documentChanges":[doc(&p.uri,1,2),{"kind":"delete","uri":other}]}))
                .unwrap();
        assert!(matches!(
            p.client.apply_workspace_edit(&mut p.store, &resource),
            Err(UnsupportedResourceOperation)
        ));
        let missing = from_value(json!({"changes":{"file:///missing.fret":[]}})).unwrap();
        assert!(matches!(
            p.client.apply_workspace_edit(&mut p.store, &missing),
            Err(MissingDocument(_))
        ));
        if mode == SettlementMode::HostSettled {
            assert!(matches!(
                p.client.apply_workspace_edit(&mut p.store, &plan(1)),
                Err(Batch(_))
            ));
            assert_eq!(p.store.document(k).unwrap().rope(), &"xyz");
        } else {
            insert(&mut p.store, k, "q");
            assert!(matches!(
                p.client.apply_workspace_edit(&mut p.store, &plan(1)),
                Err(RevisionMismatch(_))
            ));
            assert_eq!(p.store.document(k).unwrap().rope(), &"qxyz");
        }
        assert_eq!(p.store.document(p.key).unwrap().rope(), &"😀abc");
        assert_eq!(p.store.document(p.key).unwrap().revision(), 0);
    }
}
#[test]
fn both_workspace_shapes_commit_as_a_single_batch() {
    for form in 0..3 {
        let mut p = Peer::new(json!({"textDocumentSync":2}));
        let other: Uri = "file:///two.fret".parse().unwrap();
        let k = p.store.open_document("xyz", SettlementMode::Standalone);
        p.client
            .did_open(&p.store, other.clone(), k, "fret")
            .unwrap();
        let text = |a| json!([{"range":range(a,a+1),"newText":"!"}]);
        let doc = |u: &Uri, a| json!({"textDocument":{"uri":u,"version":1},"edits":text(a)});
        let mut edit: WorkspaceEdit = from_value(if form == 0 {
            json!({"changes":{"file:///one.fret":text(2),"file:///two.fret":text(0)}})
        } else {
            json!({"documentChanges":[doc(&p.uri,2),doc(&other,0)]})
        })
        .unwrap();
        if form == 2 {
            let Some(ls_types::DocumentChanges::Edits(ds)) = edit.document_changes.take() else {
                panic!()
            };
            edit.document_changes = Some(ls_types::DocumentChanges::Operations(
                ds.into_iter()
                    .map(ls_types::DocumentChangeOperation::Edit)
                    .collect(),
            ));
        }
        let receipt = p.client.apply_workspace_edit(&mut p.store, &edit).unwrap();
        assert_eq!(receipt.outcomes().len(), 2);
        assert_eq!(p.store.document(k).unwrap().rope(), &"!yz");
        assert_eq!(p.store.document(p.key).unwrap().rope(), &"😀!bc");
    }
}
#[test]
fn resolved_lens_and_signature() {
    let mut p = Peer::new(json!({"codeLensProvider":{},"signatureHelpProvider":{}}));
    let id = p.client.request_code_lens(&p.uri).unwrap();
    p.lenses(id, "2 references");
    assert_eq!(p.doc().lenses()[0].range, 4..5);
    let id = p.request(SignatureHelp);
    let LspEvent::Response(_, r) = p.reply(
        id,
        json!({"signatures":[{"label":"😀(x)","parameters":[{"label":[3,4]}]}]}),
    ) else {
        panic!()
    };
    let LspResult::SignatureHelp(help) = *r else {
        panic!()
    };
    assert_eq!(help.signatures[0].label, "😀(x)");
    #[cfg(feature = "editor-view")]
    {
        assert_eq!(signature_help(&help).active_parameter, Some(5..6));
        let (mut target, items, _client) =
            completion_view(json!([{"label":"f","insertText":"f(${1:x})$0","insertTextFormat":2}]));
        assert!(apply_completions(&mut target, items, ""));
        assert!(target.handle_ide_key(editor::IdeKey::Enter, 1, 0).unwrap());
        assert_eq!(target.rope(), &"😀af(x)bc");
        let mut v = editor::EditorView::new("😀abc", Default::default(), Default::default());
        let mut cache = editor::TextLayoutCache::default();
        let bounds = fret_render::Rect::new(0., 0., 500., 250.);
        let h = CodeLensLayer::install(&mut v, p.doc().lenses(), 100).unwrap();
        v.prepare_frame(bounds, &mut cache);
        let hit = v.snapshot().overlay_hits()[0];
        let r = hit.bounds();
        assert_eq!(h.command(hit.action()), Some(100));
        assert_eq!(
            v.pointer_down([r.x + 1., r.y + 1.], 1, Default::default(), 0, &mut cache)
                .overlay_action,
            Some(hit.action())
        );
        assert!(v.remove_layer(h.layer()));
        assert_eq!(h.command(hit.action()), None);
        assert!(v.captured_overlay().is_none());
        v.prepare_frame(bounds, &mut cache);
        assert!(v.snapshot().bands().is_empty() && v.snapshot().overlay_hits().is_empty());
    }
}

#[test]
fn delayed_acceptance_rechecks_even_unversioned_edits() {
    let mut p = Peer::new(json!({"renameProvider":true,"textDocumentSync":2}));
    let id = p.request(Rename);
    let LspEvent::Response(ctx, result) = p.reply(
        id,
        json!({"changes":{"file:///one.fret":[{"range":range(2,3),"newText":"!"}]}}),
    ) else {
        panic!()
    };
    let LspResult::Rename(edit) = *result else {
        panic!()
    };
    p.edit();
    assert!(matches!(
        p.client.apply_response_edit(&mut p.store, &ctx, &edit),
        Err(WorkspaceEditError::RevisionMismatch(_))
    ));
    assert_eq!(p.store.document(p.key).unwrap().rope(), &"x😀abc");
}

#[test]
fn diagnostics_eviction_and_missed_delta_recover_from_full_text() {
    let mut p = Peer::new(json!({"textDocumentSync":2}));
    p.store.set_revision_limits(p.key, 2, 4096).unwrap();
    for _ in 0..4 {
        insert(&mut p.store, p.key, "a");
    }
    let delta = insert(&mut p.store, p.key, "b");
    let message = |version| {
        from_value(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":"file:///one.fret","version":version,"diagnostics":[]}})).unwrap()
    };
    assert!(matches!(
        p.client
            .receive(&p.store, p.client.connection_gen(), message(1))
            .unwrap(),
        Some(LspEvent::ResyncRequired {
            capability: Diagnostics,
            reason: ResyncReason::RevisionEvicted,
            ..
        })
    ));
    p.client.did_change(&p.store, &p.uri, &delta).unwrap();
    assert!(p.doc().needs_resync(Diagnostics));
    let JsonRpcMessage::Notification(n) = p.client.take_outbound().pop().unwrap() else {
        panic!()
    };
    assert_eq!(
        n.params.unwrap()["contentChanges"],
        json!([{"text":"baaaa😀abc"}])
    );
    assert!(matches!(
        p.client
            .receive(&p.store, p.client.connection_gen(), message(2))
            .unwrap(),
        Some(LspEvent::Diagnostics(_))
    ));
    assert!(!p.doc().needs_resync(Diagnostics));
}

#[cfg(feature = "editor-view")]
#[test]
fn provider_symbols_drive_sticky_scroll_only_on_their_own_snapshot() {
    use editor::{EditorView, StickyScrollLayer, TextLayoutCache};
    let text = "header\n".repeat(80);
    let mut view = EditorView::new(&text, Default::default(), Default::default());
    let layer = StickyScrollLayer::default();
    let observer = layer.handle();
    view.add_layer(layer);
    let mut cache = TextLayoutCache::default();
    let bounds = fret_render::Rect::new(0., 0., 500., 200.);
    let entries = [(0, 70), (2, 50)].map(|(start, end)| {
        let mut s = DocumentSymbolEntry::default();
        s.range = start * 7..end * 7;
        s.kind = Some(ls_types::SymbolKind::FUNCTION);
        s
    });
    view.prepare_frame(bounds, &mut cache);
    let original = view.snapshot().scope_headers().cloned();
    view.set_scope_headers(Some(scope_headers(view.rope(), &entries)));
    assert_eq!(view.snapshot().scope_headers(), original.as_ref());
    view.prepare_frame(bounds, &mut cache);
    view.scroll_line_to_viewport_y(20, 0.);
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(observer.pinned_count(), 2);
    assert!(view.paste("edited", 1).unwrap());
    view.prepare_frame(bounds, &mut cache);
    view.scroll_line_to_viewport_y(20, 0.);
    view.prepare_frame(bounds, &mut cache);
    assert_eq!(observer.pinned_count(), 0);
}

impl Peer {
    fn publish(&mut self, generation: u64, version: Option<i32>, empty: bool) -> bool {
        let diagnostics = if empty {
            json!([])
        } else {
            json!([{"range":range(2,3),"message":"issue"}])
        };
        let m = from_value(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":self.uri,"diagnostics":diagnostics,"version":version}})).unwrap();
        self.client
            .receive(&self.store, generation, m)
            .unwrap()
            .is_some()
    }
}
#[test]
fn diagnostic_generations_and_close_clear() {
    let mut p = Peer::new(json!({}));
    let g = p.client.connection_gen();
    assert!(p.publish(g, None, false));
    p.client.did_close(&p.uri).unwrap();
    p.client
        .did_open(&p.store, p.uri.clone(), p.key, "fret")
        .unwrap();
    assert_eq!(p.doc().lsp_version(), 2);
    assert!(!p.publish(g, Some(1), false));
    assert!(p.publish(g, Some(2), false));
    assert!(!p.publish(g, None, true));
    assert_eq!(p.doc().diagnostics().entries().len(), 1);
    p.client.invalidate_provider(&p.uri);
    assert!(!p.publish(g, None, false));
    assert!(!p.publish(g, Some(2), false));
    p.edit();
    assert!(p.publish(g, Some(3), false));
    p.client.initialize(None).unwrap();
    p.reply(
        JsonRpcId::Number(2),
        json!({"capabilities":{"textDocumentSync":2}}),
    );
    p.client
        .did_open(&p.store, p.uri.clone(), p.key, "fret")
        .unwrap();
    assert!(!p.publish(g, Some(1), false));
    assert!(!p.publish(g, None, false));
    assert!(p.publish(p.client.connection_gen(), None, false));
}
#[test]
fn foreign_delta_is_rejected_before_advancing_a_matching_key() {
    let mut p = Peer::new(json!({}));
    let mut q = Peer::new(json!({}));
    assert_eq!(p.key, q.key);
    let own = insert(&mut p.store, p.key, "x");
    let foreign = insert(&mut q.store, q.key, "y");
    assert_ne!(own.store_id(), foreign.store_id());
    assert_eq!(own.before_rope_id(), p.doc().rope().id());
    assert!(matches!(
        p.client.did_change(&p.store, &p.uri, &foreign),
        Err(LspClientError::OutOfSync)
    ));
    assert_eq!(p.doc().lsp_version(), 1);
    assert!(p.client.take_outbound().is_empty());
    p.client.did_change(&p.store, &p.uri, &own).unwrap();
    assert_eq!(own.after_rope_id(), p.doc().rope().id());
}
#[test]
fn negotiated_sync_lifecycle_and_unsent_revisions() {
    for (sync, opens) in [
        (json!(0), false),
        (json!(1), true),
        (json!(2), true),
        (json!({"change":2,"openClose":false}), false),
        (
            json!({"openClose":true,"change":0,"save":{"includeText":true}}),
            true,
        ),
    ] {
        let mut p = Peer::new(json!({"hoverProvider":true}));
        p.key = p.store.open_document("😀abc", SettlementMode::HostSettled);
        p.client = LspClientState::new();
        assert!(
            p.client
                .did_open(&p.store, p.uri.clone(), p.key, "x")
                .is_err()
        );
        p.client.initialize(None).unwrap();
        assert!(
            p.client
                .did_open(&p.store, p.uri.clone(), p.key, "x")
                .is_err()
        );
        let JsonRpcMessage::Request(init) = p.client.take_outbound().pop().unwrap() else {
            panic!()
        };
        assert_eq!(
            init.params.as_ref().unwrap()["capabilities"]["textDocument"]["completion"]["completionItem"]
                ["snippetSupport"],
            false
        );
        assert_eq!(
            init.params.unwrap()["capabilities"]["textDocument"]["synchronization"]["didSave"],
            true
        );
        p.reply(
            init.id,
            json!({"capabilities":{"textDocumentSync":sync,"hoverProvider":true}}),
        );
        p.client
            .did_open(&p.store, p.uri.clone(), p.key, "x")
            .unwrap();
        assert_eq!(p.client.take_outbound().len(), 1 + usize::from(opens));
        let TransactionOutcome::Committed(delta) = p
            .store
            .sync_host_authoritative(p.key, ChangeSet::empty(7), 1)
            .unwrap()
        else {
            panic!()
        };
        p.client.did_change(&p.store, &p.uri, &delta).unwrap();
        assert_eq!(
            (
                p.doc().revision(),
                p.doc().local_revision(),
                p.doc().lsp_version()
            ),
            (0, 1, 1)
        );
        assert!(p.client.take_outbound().is_empty());
        assert!(p.publish(p.client.connection_gen(), Some(1), false));
        let current:WorkspaceEdit=from_value(json!({"documentChanges":[{"textDocument":{"uri":p.uri,"version":1},"edits":[{"range":range(2,3),"newText":"z"}]}]})).unwrap();
        // The version fence succeeds and the store gets to enforce host settlement.
        assert!(matches!(
            p.client.apply_workspace_edit(&mut p.store, &current),
            Err(WorkspaceEditError::Batch(_))
        ));
        let id = p.request(Hover);
        p.client.take_outbound();
        let TransactionOutcome::Committed(delta) = p
            .store
            .sync_host_authoritative(
                p.key,
                ChangeSet::from_edits(7, [TextEdit::insert(0, "x")]).unwrap(),
                2,
            )
            .unwrap()
        else {
            panic!()
        };
        p.client.did_change(&p.store, &p.uri, &delta).unwrap();
        if p.client.capabilities().sync_kind == ls_types::TextDocumentSyncKind::NONE {
            assert!(p.client.take_outbound().is_empty());
            assert_eq!(p.doc().lsp_version(), 1);
            assert_eq!(p.doc().rope(), &"😀abc");
            assert!(matches!(
                p.client.apply_workspace_edit(&mut p.store, &current),
                Err(WorkspaceEditError::RevisionMismatch(_))
            ));
            assert!(matches!(
                p.client.request(&p.uri, Hover, json!({})),
                Err(LspClientError::OutOfSync)
            ));
            assert!(matches!(
                p.reply(id, Value::Null),
                LspEvent::DiscardedStale { .. }
            ));
            assert!(!p.publish(p.client.connection_gen(), Some(1), false));
        } else {
            assert_eq!(p.doc().lsp_version(), 2);
            assert_eq!(p.client.take_outbound().len(), 1);
        }
        p.client.did_save(&p.uri).unwrap();
        assert_eq!(
            p.client.take_outbound().len(),
            usize::from(p.client.capabilities().save)
        );
        p.client.did_close(&p.uri).unwrap();
        assert_eq!(p.client.take_outbound().len(), usize::from(opens));
        p.client
            .did_open(&p.store, p.uri.clone(), p.key, "x")
            .unwrap();
        p.request(Hover);
        p.client.shutdown().unwrap();
        assert!(p.client.did_save(&p.uri).is_err());
        assert!(matches!(
            p.client.did_close(&p.uri),
            Err(LspClientError::NotRunning)
        ));
        assert!(p.client.request(&p.uri, Hover, json!({})).is_err());
        let JsonRpcMessage::Request(r) = p.client.take_outbound().pop().unwrap() else {
            panic!()
        };
        assert!(matches!(p.reply(r.id, Value::Null), LspEvent::Shutdown));
        assert!(p.client.document(&p.uri).is_none());
        assert_eq!(p.client.pending_usage(), (0, 0));
        assert!(
            matches!(p.client.take_outbound().as_slice(),[JsonRpcMessage::Notification(n)] if n.method=="exit")
        );
        assert!(p.client.shutdown().is_err());
    }
}
#[test]
fn bounded_requests_cancel_superseded_work_and_fence_errors() {
    let mut p = Peer::new(json!({}));
    let mut cfg = LspClientConfig::default();
    cfg.max_pending_requests = 1;
    cfg.max_snapshot_bytes = 32;
    p.client = LspClientState::with_config(cfg);
    p.client.initialize(None).unwrap();
    p.reply(
        JsonRpcId::Number(1),
        json!({"capabilities":{"hoverProvider":true,"textDocumentSync":2,"codeLensProvider":{}}}),
    );
    p.client
        .did_open(&p.store, p.uri.clone(), p.key, "x")
        .unwrap();
    let old = p.request(CodeLens);
    p.client.take_outbound();
    let new = p.request(CodeLens);
    assert!(
        matches!(p.client.take_outbound().as_slice(),[JsonRpcMessage::Notification(n),JsonRpcMessage::Request(_)] if n.method=="$/cancelRequest" && n.params==Some(json!({"id":old})))
    );
    assert_eq!(p.client.pending_usage(), (1, 7 + p.uri.as_str().len()));
    assert!(matches!(
        p.client.request(&p.uri, Hover, json!({})),
        Err(LspClientError::PendingLimit)
    ));
    let e =
        from_value(json!({"jsonrpc":"2.0","id":new,"error":{"code":-1,"message":"oops"}})).unwrap();
    assert!(
        matches!(p.client.receive(&p.store,p.client.connection_gen(),e).unwrap(),Some(LspEvent::Error{request_id,context:Some(ctx),..}) if request_id==new && ctx.uri()==&p.uri && ctx.capability()==CodeLens)
    );
    assert!(matches!(
        p.lenses(old, "old"),
        LspEvent::DiscardedStale { .. }
    ));
    let id = p.request(Hover);
    assert!(p.client.cancel_request(&id));
    assert_eq!(p.client.pending_usage(), (0, 0));
    let d = insert(&mut p.store, p.key, &"x".repeat(64));
    p.client.did_change(&p.store, &p.uri, &d).unwrap();
    assert!(matches!(
        p.client.request(&p.uri, Hover, json!({})),
        Err(LspClientError::PendingLimit)
    ));
}
#[test]
fn semantic_validation_retains_good_baseline_until_full_recovery() {
    let mut p = Peer::new(
        json!({"semanticTokensProvider":{"legend":{"tokenTypes":["keyword"],"tokenModifiers":[]},"full":{"delta":true}}}),
    );
    let valid = json!({"resultId":"good","data":[0,2,1,0,0]});
    for data in [
        vec![0, 0, 4, 0, 0, 0, 2, 3, 0, 0],
        vec![0, 2, 4, 0, 0],
        vec![0, 2, 1, 1, 0],
        vec![0, 1, 1, 0, 0],
        vec![0, 0, 1, 0, 0],
        vec![0, 2, 0, 0, 0],
        vec![0, 2, 1, 0, 1],
        vec![1, 0, 1, 0, 0],
    ] {
        let id = p.request(SemanticTokensFull);
        assert!(matches!(p.reply(id, valid.clone()), LspEvent::Response(..)));
        assert!(!p.doc().needs_resync(SemanticTokensFull));
        let id = p.request(SemanticTokensDelta);
        assert!(matches!(
            p.reply(
                id,
                json!({"resultId":"bad","edits":[{"start":0,"deleteCount":5,"data":data}]})
            ),
            LspEvent::ResyncRequired {
                reason: ResyncReason::FallbackToFull,
                ..
            }
        ));
        assert!(p.doc().needs_resync(SemanticTokensFull));
        assert_eq!(p.doc().semantic_tokens().result_id(), Some("good"));
        assert_eq!(p.doc().semantic_tokens().raw_data(), [0, 2, 1, 0, 0]);
    }
}
#[test]
fn workspace_checks_only_participants_including_provider_epoch() {
    for invalidate in [false, true] {
        let mut p = Peer::new(json!({"renameProvider":true}));
        let other: Uri = "file:///two.fret".parse().unwrap();
        let third: Uri = "file:///three.fret".parse().unwrap();
        for uri in [&other, &third] {
            let key = p.store.open_document("abc", SettlementMode::Standalone);
            p.client.did_open(&p.store, uri.clone(), key, "x").unwrap();
        }
        let id = p.request(Rename);
        let d = insert(&mut p.store, p.client.document(&third).unwrap().key(), "x");
        p.client.did_change(&p.store, &third, &d).unwrap();
        let LspEvent::Response(ctx, r) = p.reply(
            id,
            json!({"changes":{"file:///two.fret":[{"range":range(0,1),"newText":"z"}]}}),
        ) else {
            panic!()
        };
        let LspResult::Rename(edit) = *r else {
            panic!()
        };
        if invalidate {
            p.client.invalidate_provider(&other);
        }
        assert_eq!(
            p.client
                .apply_response_edit(&mut p.store, &ctx, &edit)
                .is_err(),
            invalidate
        );
    }
}
#[test]
fn invalid_writes_are_rejected_atomically() {
    let mut p = Peer::new(json!({"completionProvider":{},"documentFormattingProvider":true}));
    for bad in [
        range(1, 2),
        range(2, 6),
        range(4, 2),
        range(2, 4),
        range(3, 3),
    ] {
        let good = json!({"range":range(2,4),"newText":"z"});
        let invalid = json!({"range":bad,"newText":"?"});
        for (channel, result) in [
            (
                Completion,
                json!([{"label":"z","textEdit":good,"additionalTextEdits":[invalid]}]),
            ),
            (Formatting, json!([good, invalid])),
        ] {
            let id = p.request(channel);
            let m = from_value(json!({"jsonrpc":"2.0","id":id,"result":result})).unwrap();
            assert!(matches!(
                p.client.receive(&p.store, p.client.connection_gen(), m),
                Err(LspClientError::InvalidEdit)
            ));
        }
    }
}

#[cfg(feature = "editor-view")]
fn completion_view(items: Value) -> (editor::EditorView, CompletionBatch, LspClientState) {
    let mut p = Peer::new(json!({"completionProvider":{}}));
    let id = p.request(Completion);
    let LspEvent::Response(_, r) = p.reply(id, items) else {
        panic!()
    };
    let LspResult::Completion(batch) = *r else {
        panic!()
    };
    let key = p.store.open_view(p.key).unwrap();
    let mut v =
        editor::EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(p.store)), key)
            .unwrap();
    v.set_selection(editor::SelectionSet::caret(5));
    (v, batch, p.client)
}
#[cfg(feature = "editor-view")]
#[test]
fn completion_alternatives_auto_import_delete_and_snapshot() {
    use editor::{CompletionInsertMode::*, IdeKey};
    for (mode, expected) in [(Insert, "use x;\n😀f(x)bc"), (Replace, "use x;\n😀f(x)c")] {
        let (mut v, items, _client) = completion_view(
            json!([{"label":"f","insertTextFormat":2,"textEdit":{"insert":range(2,3),"replace":range(2,4),"newText":"f(${1:x})$0"},"additionalTextEdits":[{"range":range(0,0),"newText":"use x;\n"}]}]),
        );
        let session = completion_session(&v, items, "")
            .unwrap()
            .with_insert_mode(mode);
        v.start_completion(session);
        assert!(v.handle_ide_key(IdeKey::Enter, 1, 0).unwrap());
        assert_eq!(v.rope(), &expected);
        assert_eq!(v.selection().primary().range(), 13..14);
        assert!(v.undo().unwrap());
        assert_eq!(v.rope(), &"😀abc");
    }
    let (mut v, items, _client) =
        completion_view(json!([{"label":"remove","textEdit":{"range":range(2,4),"newText":""}}]));
    let session = completion_session(&v, items, "").unwrap();
    v.start_completion(session.clone());
    assert!(v.handle_ide_key(IdeKey::Enter, 1, 0).unwrap());
    assert_eq!(v.rope(), &"😀c");
    v.start_completion(session);
    assert!(!v.handle_ide_key(IdeKey::Enter, 1, 1).unwrap());
    assert_eq!(v.rope(), &"😀c");
}
#[cfg(feature = "editor-view")]
#[test]
fn snippet_menu_expands_only_the_accepted_template() {
    let template = format!("${{1:{}}}{}$0", "a".repeat(4096), "$1".repeat(255));
    let rows = vec![json!({"label":"heavy","insertTextFormat":2,"insertText":template}); 1024];
    let (mut v, batch, _client) = completion_view(Value::Array(rows));
    let stats = allocation_counter::measure(|| assert!(apply_completions(&mut v, batch, "")));
    assert!(stats.bytes_total < 2 * 1024 * 1024, "{stats:?}");
    let menu = v.completion().unwrap();
    assert_eq!(menu.matches().len(), 1024);
    assert!(menu.selected().unwrap().snippet_tabstops.is_empty());
    assert!(v.handle_ide_key(editor::IdeKey::Enter, 1, 0).unwrap());
    assert_eq!(v.rope().len_bytes(), 7 + 1024 * 1024);
    let (_, batch, _client) = completion_view(
        json!([{"label":"small"},{"label":"large","insertText":"x".repeat(MAX_COMPLETION_BYTES)}]),
    );
    assert_eq!(batch.len(), 1);
    let (_, batch, _client) = completion_view(Value::Array(vec![
        json!({"label":"x"});
        MAX_COMPLETION_ITEMS + 1
    ]));
    assert_eq!(batch.len(), MAX_COMPLETION_ITEMS);
}
#[cfg(feature = "editor-view")]
#[test]
fn lens_cache_is_bounded_and_actions_die_on_scroll_and_reinstall() {
    let mut v = editor::EditorView::from_text(&"line\n".repeat(2000));
    let entries: Vec<_> = (0..2000)
        .map(|i| {
            let mut entry = CodeLensEntry::default();
            entry.range = i * 5..i * 5 + 1;
            let title = format!(
                "refs {i} {}",
                "x".repeat(if i % 10 == 0 { 1500 } else { 10 })
            );
            entry.command = Some(from_value(json!({"title": title, "command":"show"})).unwrap());
            entry
        })
        .collect();
    let bounds = fret_render::Rect::new(0., 0., 500., 230.);
    let mut cache = editor::TextLayoutCache::default();
    let h = CodeLensLayer::install(&mut v, &entries, 100).unwrap();
    v.prepare_frame(bounds, &mut cache);
    let hit = v.snapshot().overlay_hits()[0];
    let r = hit.bounds();
    assert_eq!(h.command(hit.action()), Some(100));
    v.pointer_down([r.x + 1., r.y + 1.], 1, Default::default(), 0, &mut cache);
    assert!(v.captured_overlay().is_some());
    for i in 1..50 {
        v.scroll_line_to_viewport_y(i * 35, 0.);
        v.prepare_frame(bounds, &mut cache);
        assert_eq!(h.command(hit.action()), None);
        let (n, b) = h.cache_usage();
        assert!(n <= CodeLensLayer::MAX_ENTRIES && b <= CodeLensLayer::MAX_BYTES);
    }
    assert!(v.release_pointer().is_none());
    let mut list = fret_render::DrawList::new();
    let mut scroll = || {
        for i in 0..6 {
            v.set_scroll(0., 440. + i as f64 * 4.);
            list.clear();
            v.paint(bounds, 1., &mut cache, &mut list);
            assert!(!v.snapshot().overlay_hits().is_empty());
        }
    };
    scroll();
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
    let old = v.snapshot().overlay_hits()[0].action();
    assert!(h.command(old).is_some());
    assert!(v.remove_layer(h.layer()));
    assert_eq!(h.command(old), None);
    let new = CodeLensLayer::install(&mut v, &entries, 100).unwrap();
    v.prepare_frame(bounds, &mut cache);
    assert_eq!(new.command(old), None);
}
#[cfg(feature = "editor-view")]
#[test]
fn provider_headers_before_large_file_syntax() {
    let mut v = editor::EditorView::from_text(
        &"fn example() { // this line takes some work to tokenize\n".repeat(12000),
    );
    let layer = editor::StickyScrollLayer::default();
    let h = layer.handle();
    v.add_layer(layer);
    let mut symbol = DocumentSymbolEntry::default();
    symbol.range = 0..v.rope().len_bytes();
    v.set_scope_headers(Some(scope_headers(v.rope(), &[symbol])));
    let bounds = fret_render::Rect::new(0., 0., 500., 230.);
    let mut cache = editor::TextLayoutCache::default();
    v.prepare_frame(bounds, &mut cache);
    v.scroll_line_to_viewport_y(50, 0.);
    v.prepare_frame(bounds, &mut cache);
    assert!(v.snapshot().syntax_pass().is_none());
    assert_eq!(h.pinned_count(), 1);
    let clip = v.snapshot().interactive_code_rect();
    while v.advance_background_work(editor::StepBudget::UNLIMITED) {}
    v.prepare_frame(bounds, &mut cache);
    assert!(v.snapshot().syntax_pass().is_some());
    assert_eq!(h.pinned_count(), 1);
    assert_eq!(v.snapshot().interactive_code_rect(), clip);
}

#[cfg(feature = "editor-view")]
#[test]
fn host_settles_primary_snippet_and_import_as_one_proposal() {
    let mut p = Peer::new(json!({"completionProvider":{}}));
    p.client.did_close(&p.uri).unwrap();
    p.key = p.store.open_document("😀abc", SettlementMode::HostSettled);
    p.client
        .did_open(&p.store, p.uri.clone(), p.key, "fret")
        .unwrap();
    let id = p.request(Completion);
    let LspEvent::Response(_,r)=p.reply(id,json!([{"label":"f","insertTextFormat":2,"textEdit":{"range":range(2,4),"newText":"f(${1:x})$0"},"additionalTextEdits":[{"range":range(0,0),"newText":"use x;\n"}]}])) else {panic!()};
    let LspResult::Completion(batch) = *r else {
        panic!()
    };
    let key = p.store.open_view(p.key).unwrap();
    let mut v =
        editor::EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(p.store)), key)
            .unwrap();
    v.set_selection(editor::SelectionSet::caret(5));
    assert!(apply_completions(&mut v, batch, ""));
    assert!(v.handle_ide_key(editor::IdeKey::Enter, 1, 0).unwrap());
    assert_eq!(v.rope(), &"😀abc");
    assert!(!v.snippet_active());
    let TransactionOutcome::Proposed(proposal) = v.take_last_commit_result().unwrap().unwrap()
    else {
        panic!()
    };
    assert_eq!(proposal.changes().edits().count(), 2);
    v.settle_host_proposal(
        proposal.proposal_id(),
        editor::HostSettlementDecision::Applied {
            canonical: proposal.changes().clone(),
            revision: 1,
        },
    )
    .unwrap();
    assert_eq!(v.rope(), &"use x;\n😀f(x)c");
    assert_eq!(v.selection().primary().range(), 13..14);
}

#[cfg(feature = "editor-view")]
#[test]
fn lens_hits_respect_pinned_rows_independent_of_registration_order() {
    for sticky_first in [false, true] {
        let mut v = editor::EditorView::from_text(&"line\n".repeat(100));
        let mut symbol = DocumentSymbolEntry::default();
        symbol.range = 0..v.rope().len_bytes();
        v.set_scope_headers(Some(scope_headers(v.rope(), &[symbol])));
        let mut lens = CodeLensEntry::default();
        lens.range = 50..51;
        lens.command = Some(from_value(json!({"title":"run","command":"run"})).unwrap());
        if sticky_first {
            v.add_layer(editor::StickyScrollLayer::default());
        }
        let handle = CodeLensLayer::install(&mut v, &[lens], 0).unwrap();
        if !sticky_first {
            v.add_layer(editor::StickyScrollLayer::default());
        }
        let bounds = fret_render::Rect::new(0., 0., 500., 340.);
        let mut cache = editor::TextLayoutCache::default();
        v.prepare_frame(bounds, &mut cache);
        let initial = v.snapshot().bands()[0].rect().y;
        let top = v.snapshot().regions().code_rect.y;
        for offset in [10., -10.] {
            v.set_scroll(0., f64::from(initial - top - offset));
            v.prepare_frame(bounds, &mut cache);
            let f = v.snapshot();
            let clip = f.interactive_code_rect();
            assert!(clip.y > top);
            let hit = f
                .overlay_hits()
                .iter()
                .find(|r| handle.command(r.action()).is_some());
            if offset > 0. {
                let r = hit.unwrap().bounds();
                assert_eq!(r.y, clip.y);
                assert!(r.height < 20.);
            } else {
                assert!(hit.is_none());
            }
        }
    }
}

impl Peer {
    fn batch(&mut self, rows: Value) -> CompletionBatch {
        let id = self.request(Completion);
        let LspEvent::Response(ctx, result) = self.reply(id, rows) else {
            panic!()
        };
        assert_eq!(ctx.request_byte(), Some(5));
        let LspResult::Completion(batch) = *result else {
            panic!()
        };
        assert!(self.client.is_completion_batch_valid(&batch));
        batch
    }
}
#[test]
fn returned_batches_expire_with_provider_open_request_and_connection() {
    for boundary in 0..5 {
        let mut p = Peer::new(json!({"completionProvider":{}}));
        let batch = p.batch(json!([{"label":"foo"}]));
        match boundary {
            0 => p.client.invalidate_provider(&p.uri),
            1 => {
                p.client.did_close(&p.uri).unwrap();
                p.client
                    .did_open(&p.store, p.uri.clone(), p.key, "fret")
                    .unwrap();
            }
            2 => {
                p.request(Completion);
            }
            3 => p.client.shutdown().unwrap(),
            _ => p.client.initialize(None).unwrap(),
        }
        assert!(!p.client.is_completion_batch_valid(&batch));
        #[cfg(feature = "editor-view")]
        {
            let key = p.store.open_view(p.key).unwrap();
            let mut v = editor::EditorView::from_store(
                std::rc::Rc::new(std::cell::RefCell::new(p.store)),
                key,
            )
            .unwrap();
            v.set_selection(editor::SelectionSet::caret(5));
            assert!(!apply_completions(&mut v, batch, ""));
        }
    }
}
#[test]
fn completion_requires_strict_position_and_containing_alternatives() {
    let mut p = Peer::new(json!({"completionProvider":{}}));
    for params in [
        json!({}),
        json!({"position":{"line":0,"character":1}}),
        json!({"position":{"line":0,"character":6}}),
    ] {
        assert!(matches!(
            p.client.request(&p.uri, Completion, params),
            Err(LspClientError::InvalidEdit)
        ));
    }
    assert!(p.client.take_outbound().is_empty());
    for edit in [
        json!({"range":range(4,5),"newText":"x"}),
        json!({"insert":range(2,2),"replace":range(2,4),"newText":"x"}),
        json!({"insert":range(4,4),"replace":range(4,5),"newText":"x"}),
        json!({"insert":range(2,4),"replace":range(2,3),"newText":"x"}),
    ] {
        let id = p.request(Completion);
        let message =
            from_value(json!({"jsonrpc":"2.0","id":id,"result":[{"label":"x","textEdit":edit}]}))
                .unwrap();
        assert!(matches!(
            p.client
                .receive(&p.store, p.client.connection_gen(), message),
            Err(LspClientError::InvalidEdit)
        ));
    }
}
#[test]
fn completion_counts_keys_and_non_string_nodes() {
    let mut p = Peer::new(json!({"completionProvider":{}}));
    for data in [
        json!({("x".repeat(MAX_COMPLETION_BYTES)):0}),
        Value::Array(vec![json!({}); MAX_COMPLETION_NODES]),
        Value::Array(vec![json!(1); MAX_COMPLETION_NODES]),
    ] {
        let batch = p.batch(json!([{"label":"ok"},{"label":"bad","data":data}]));
        assert_eq!(batch.len(), 1);
    }
}
#[cfg(feature = "editor-view")]
#[test]
fn shared_rope_never_transfers_batch_or_session_authority() {
    for foreign in [false, true] {
        let mut p = Peer::new(json!({"completionProvider":{}}));
        let rope = p.doc().rope().clone();
        let mut other = EditorStore::new();
        let second = if foreign { &mut other } else { &mut p.store };
        let b = second.open_rope(rope, SettlementMode::Standalone);
        let kb = second.open_view(b).unwrap();
        let ka = p.store.open_view(p.key).unwrap();
        let store =
            editor::SharedEditorStore::new(std::cell::RefCell::new(std::mem::take(&mut p.store)));
        let mut a = editor::EditorView::from_store(store.clone(), ka).unwrap();
        let mut b = editor::EditorView::from_store(
            if foreign {
                editor::SharedEditorStore::new(std::cell::RefCell::new(other))
            } else {
                store.clone()
            },
            kb,
        )
        .unwrap();
        for v in [&mut a, &mut b] {
            v.set_selection(editor::SelectionSet::caret(5));
        }
        assert_eq!(a.rope().id(), b.rope().id());
        let mut batch = || {
            let id = p.request(Completion);
            let msg=from_value(json!({"jsonrpc":"2.0","id":id,"result":[{"label":"foo","textEdit":{"range":range(2,3),"newText":"foo"},"additionalTextEdits":[{"range":range(0,0),"newText":"use x;\n"}]}]})).unwrap();
            let Some(LspEvent::Response(_, r)) = p
                .client
                .receive(&store.borrow(), p.client.connection_gen(), msg)
                .unwrap()
            else {
                panic!()
            };
            let LspResult::Completion(batch) = *r else {
                panic!()
            };
            batch
        };
        assert!(!apply_completions(&mut b, batch(), ""));
        let session = completion_session(&a, batch(), "").unwrap();
        b.start_completion(session.clone());
        assert!(b.completion().is_none());
        assert!(!b.handle_ide_key(editor::IdeKey::Enter, 1, 1).unwrap());
        a.start_completion(session);
        assert!(a.completion().is_some());
        p.client.invalidate_provider(&p.uri);
        assert!(!a.handle_ide_key(editor::IdeKey::Enter, 1, 2).unwrap());
        assert_eq!(a.rope(), &"😀abc");
        assert_eq!(b.rope(), &"😀abc");
    }
}
#[cfg(feature = "editor-view")]
#[test]
fn moved_caret_or_selection_cannot_install_or_accept_a_completion() {
    for selection in [
        editor::SelectionRange::new(6, 7),
        editor::SelectionRange::caret(6),
    ] {
        for installed in [false, true] {
            let (mut v, batch, _client) = completion_view(
                json!([{"label":"foo","additionalTextEdits":[{"range":range(0,0),"newText":"use x;\n"}]}]),
            );
            if installed {
                assert!(apply_completions(&mut v, batch, ""));
                v.set_selection(editor::SelectionSet::single(selection));
                assert!(matches!(
                    v.commit_completion_with_outcome(1),
                    Ok(TransactionOutcome::Rejected)
                ));
            } else {
                v.set_selection(editor::SelectionSet::single(selection));
                assert!(!apply_completions(&mut v, batch, ""));
            }
            assert_eq!(v.rope(), &"😀abc");
        }
    }
}
#[cfg(feature = "editor-view")]
#[test]
fn empty_inserts_fall_back_but_empty_edits_delete_and_transforms_reject() {
    for format in [1, 2] {
        for (edit, expected) in [
            (Value::Null, "😀afoobc"),
            (json!({"range":range(2,4),"newText":""}), "😀c"),
            (
                json!({"insert":range(2,3),"replace":range(2,4),"newText":""}),
                "😀c",
            ),
        ] {
            let (mut v, batch, _client) = completion_view(
                json!([{"label":"foo","insertText":"","insertTextFormat":format,"textEdit":edit}]),
            );
            assert!(apply_completions(&mut v, batch, ""));
            assert!(v.handle_ide_key(editor::IdeKey::Enter, 1, 1).unwrap());
            assert_eq!(v.rope(), &expected);
        }
    }
    for (text, accepted, expected) in [
        (
            "$TM_FILENAME${TM_FILENAME:untitled}${TM_SELECTED_TEXT}",
            true,
            "😀auntitledbc",
        ),
        ("${VAR/regex/fmt/flags}", false, "😀abc"),
    ] {
        let (mut v, batch, _client) =
            completion_view(json!([{"label":"foo","insertText":text,"insertTextFormat":2}]));
        assert!(apply_completions(&mut v, batch, ""));
        assert_eq!(
            v.handle_ide_key(editor::IdeKey::Enter, 1, 1).unwrap(),
            accepted
        );
        assert_eq!(v.rope(), &expected);
    }
}
#[cfg(feature = "editor-view")]
#[test]
fn dense_visible_lenses_survive_cache_pressure_and_revoke_immediately() {
    let store = editor::SharedEditorStore::default();
    let doc = store
        .borrow_mut()
        .open_document(&"line\n".repeat(100), SettlementMode::Standalone);
    let key = store.borrow_mut().open_view(doc).unwrap();
    let mut v = editor::EditorView::from_store(store.clone(), key).unwrap();
    let entries:Vec<_>=(0..96).map(|i|{
        let mut e=CodeLensEntry::default();e.range=i*5..i*5+1;
        e.command=Some(from_value(json!({"title":format!("{i} {}","x".repeat(if i<40 {1100} else {5})),"command":"run"})).unwrap());e
    }).collect();
    let handle = CodeLensLayer::install(&mut v, &entries, 1).unwrap();
    let mut cache = editor::TextLayoutCache::default();
    let bounds = fret_render::Rect::new(0., 0., 640., 6000.);
    v.prepare_frame(bounds, &mut cache);
    let hits = v.snapshot().overlay_hits();
    assert_eq!(hits.len(), entries.len());
    for (i, h) in hits.iter().enumerate() {
        assert_eq!(handle.command(h.action()), Some(i as u64 + 1));
    }
    let (n, bytes) = handle.cache_usage();
    assert!(n <= 64 && bytes <= 32768);
    let old = hits[0].action();
    v.attach_input(Default::default());
    assert_eq!(handle.command(old), None);
    v.prepare_frame(bounds, &mut cache);
    let old = v.snapshot().overlay_hits()[0].action();
    assert!(handle.command(old).is_some());
    assert!(store.borrow_mut().close_view(key));
    assert_eq!(handle.command(old), None);
}

#[test]
fn reactor_and_batch_follow_ups_resync_only_from_the_original_store() {
    struct Follow;
    impl core::FollowUpReactor for Follow {
        fn follow_up(&self, store: &EditorStore, d: &StoreDelta) -> Option<Transaction> {
            if d.revision() != 1 {
                return None;
            }
            let len = store.document(d.doc())?.rope().len_bytes();
            Some(Transaction::new(
                ChangeSet::from_edits(len, [TextEdit::insert(len, "!")]).unwrap(),
                EditOrigin::UserInput,
                1,
            ))
        }
    }
    for batch in [false, true] {
        let mut p = Peer::new(json!({}));
        let mut foreign = EditorStore::new();
        assert_eq!(
            foreign.open_document("😀abc", SettlementMode::Standalone),
            p.key
        );
        assert!(
            p.client
                .resync_from_store(p.uri.as_str(), &foreign)
                .is_err()
        );
        let mut docs = vec![(p.uri.clone(), p.key, "x😀abc!")];
        p.store.add_follow_up(Follow);
        if batch {
            let uri: Uri = "file:///two.fret".parse().unwrap();
            let key = p.store.open_document("def", SettlementMode::Standalone);
            p.client
                .did_open(&p.store, uri.clone(), key, "fret")
                .unwrap();
            docs.push((uri, key, "xdef!"));
            let edit=from_value(json!({"changes":{"file:///one.fret":[{"range":range(0,0),"newText":"x"}],"file:///two.fret":[{"range":range(0,0),"newText":"x"}]}})).unwrap();
            p.client.apply_workspace_edit(&mut p.store, &edit).unwrap();
        } else {
            let delta = insert(&mut p.store, p.key, "x");
            assert!(p.client.did_change(&p.store, &p.uri, &delta).is_err());
        }
        p.client.take_outbound();
        for (uri, key, expected) in docs {
            assert_eq!(p.store.document(key).unwrap().revision(), 2);
            p.client.resync_from_store(uri.as_str(), &p.store).unwrap();
            let doc = p.client.document(&uri).unwrap();
            assert!(doc.matches(&p.store));
            assert_eq!(doc.lsp_version(), 2);
            let JsonRpcMessage::Notification(n) = p.client.take_outbound().pop().unwrap() else {
                panic!()
            };
            assert_eq!(
                n.params.unwrap()["contentChanges"],
                json!([{"text":expected}])
            );
        }
    }
}
#[test]
fn equivalent_replacements_preserve_delayed_coordinates_before_and_after_sync() {
    for before in [false, true] {
        let mut p = Peer::new(
            json!({"semanticTokensProvider":{"legend":{"tokenTypes":["class"],"tokenModifiers":[]},"full":true},"inlayHintProvider":true}),
        );
        let id = p.request(SemanticTokensFull);
        let hint = p.request(InlayHint);
        let changes = ChangeSet::from_edits(7, [TextEdit::replace(4, 7, "abc")]).unwrap();
        let TransactionOutcome::Committed(delta) = p
            .store
            .dispatch_transaction(
                p.key,
                None,
                Transaction::new(changes, EditOrigin::UserInput, 0),
            )
            .unwrap()
        else {
            panic!()
        };
        if !before {
            p.client.did_change(&p.store, &p.uri, &delta).unwrap();
        }
        assert!(p.publish(p.client.connection_gen(), Some(1), false));
        let LspEvent::Response(_, result) = p.reply(id, json!({"data":[0,2,1,0,0]})) else {
            panic!()
        };
        let LspResult::Highlights(spans) = *result else {
            panic!()
        };
        assert_eq!(spans[0].span.range(), 4..5);
        p.reply(
            hint,
            json!([{"label":"T","position":{"line":0,"character":3}}]),
        );
        if before {
            p.client.did_change(&p.store, &p.uri, &delta).unwrap();
        }
        assert_eq!(p.doc().hints()[0].anchor(), 5);
        assert_eq!(p.doc().diagnostics().entries()[0].range, 4..5);
        assert!(p.doc().matches(&p.store));
        assert_eq!(p.doc().lsp_version(), 1);
        p.edit();
        assert_eq!(p.doc().diagnostics().entries()[0].range, 5..6);
    }
}
#[test]
fn semantic_provider_range_negotiation_and_recovery_matrix() {
    for range in [Some(json!(true)), Some(json!(false)), Some(json!({})), None] {
        for full in [true, false] {
            let mut provider =
                json!({"legend":{"tokenTypes":["variable"],"tokenModifiers":[]},"full":full});
            if let Some(r) = &range {
                provider["range"] = r.clone();
            }
            let mut p = Peer::new(json!({"semanticTokensProvider":provider}));
            let supported = range.as_ref().is_some_and(|r| r != false);
            assert_eq!(p.client.capabilities().semantic_tokens_range, supported);
            if !supported {
                continue;
            }
            let target = if full {
                SemanticTokensFull
            } else {
                SemanticTokensRange
            };
            let id = p.request(SemanticTokensRange);
            assert!(
                matches!(p.reply(id,json!({"data":[0,2,0,0,0]})),LspEvent::ResyncRequired{capability,reason:ResyncReason::FallbackToFull,..} if capability==target)
            );
            assert!(p.doc().needs_resync(SemanticTokensRange));
            assert_eq!(p.doc().needs_resync(SemanticTokensFull), full);
            let id = p.request(target);
            p.reply(id, json!({"data":[0,2,1,0,0]}));
            for c in [SemanticTokensFull, SemanticTokensRange, SemanticTokensDelta] {
                assert!(!p.doc().needs_resync(c));
            }
        }
    }
}
#[test]
fn stale_workspace_participant_only_removes_its_own_code_action() {
    let mut p = Peer::new(json!({"codeActionProvider":true}));
    let uri: Uri = "file:///two.fret".parse().unwrap();
    let key = p.store.open_document("def", SettlementMode::Standalone);
    p.client
        .did_open(&p.store, uri.clone(), key, "fret")
        .unwrap();
    let id = p.request(CodeAction);
    let delta = insert(&mut p.store, key, "x");
    p.client.did_change(&p.store, &uri, &delta).unwrap();
    let edits = json!([{"range":range(0,0),"newText":"x"}]);
    let LspEvent::Response(ctx, r) = p.reply(
        id,
        json!([
        {"title":"wrong version","edit":{"documentChanges":[{"textDocument":{"uri":"file:///one.fret","version":0},"edits":edits}]}},
        {"title":"both","edit":{"changes":{"file:///one.fret":edits,"file:///two.fret":edits}}},
        {"title":"one","edit":{"changes":{"file:///one.fret":edits}}},
        {"title":"run","command":"run"}]),
    ) else {
        panic!()
    };
    let LspResult::CodeAction(actions) = *r else {
        panic!()
    };
    let [
        ls_types::CodeActionOrCommand::CodeAction(a),
        ls_types::CodeActionOrCommand::Command(c),
    ] = actions.as_slice()
    else {
        panic!()
    };
    assert_eq!((&a.title[..], &c.command[..]), ("one", "run"));
    p.client
        .apply_response_edit(&mut p.store, &ctx, a.edit.as_ref().unwrap())
        .unwrap();
    assert_eq!(p.store.document(p.key).unwrap().rope(), &"x😀abc");
}
#[test]
fn formatting_and_workspace_coalesce_ordered_insertions() {
    for replace in [false, true] {
        let mut p = Peer::new(json!({"documentFormattingProvider":true}));
        let mut edits = vec![
            json!({"range":range(0,0),"newText":"A"}),
            json!({"range":range(0,0),"newText":"B"}),
        ];
        if replace {
            edits.push(json!({"range":range(0,2),"newText":"C"}));
        }
        let id = p.request(Formatting);
        let LspEvent::Response(_, r) = p.reply(id, json!(edits)) else {
            panic!()
        };
        let LspResult::Formatting(result) = *r else {
            panic!()
        };
        assert_eq!(
            result,
            if replace {
                vec![(0..4, "ABC".to_owned())]
            } else {
                vec![(0..0, "AB".to_owned())]
            }
        );
        let edit = from_value(json!({"changes":{"file:///one.fret":edits}})).unwrap();
        p.client.apply_workspace_edit(&mut p.store, &edit).unwrap();
        assert_eq!(
            p.store.document(p.key).unwrap().rope(),
            if replace { "ABCabc" } else { "AB😀abc" }
        );
    }
}

#[test]
fn delayed_provider_ranges_keep_reverse_and_nested_result_order() {
    let mut p = Peer::new(
        json!({"referencesProvider":true,"codeLensProvider":{},"documentSymbolProvider":true,"inlayHintProvider":true}),
    );
    let [refs, lenses, symbols, hints] =
        [References, CodeLens, DocumentSymbol, InlayHint].map(|cap| p.request(cap));
    let delta = ChangeSet::from_edits(
        7,
        [
            TextEdit::insert(0, "x"),
            TextEdit::insert(5, "y"),
            TextEdit::insert(7, "z"),
        ],
    )
    .unwrap();
    let TransactionOutcome::Committed(d) = p
        .store
        .dispatch_transaction(
            p.key,
            None,
            Transaction::new(delta, EditOrigin::UserInput, 0),
        )
        .unwrap()
    else {
        panic!()
    };
    p.client.did_change(&p.store, &p.uri, &d).unwrap();
    let LspEvent::Response(_,result)=p.reply(refs,json!([
        {"uri":p.uri,"range":range(4,5)}, {"uri":"file:///elsewhere","range":range(0,0)}, {"uri":p.uri,"range":range(2,5)}
    ])) else {panic!()};
    let LspResult::Locations(locations) = *result else {
        panic!()
    };
    assert_eq!(
        locations.into_iter().map(|(_, r)| r).collect::<Vec<_>>(),
        [Some(8..9), None, Some(5..9)]
    );
    p.reply(
        lenses,
        json!([{"range":range(4,5)},{"range":range(3,4)},{"range":range(2,3)}]),
    );
    assert_eq!(
        p.doc()
            .lenses()
            .iter()
            .map(|e| e.range.clone())
            .collect::<Vec<_>>(),
        [8..9, 7..8, 5..6]
    );
    p.reply(symbols,json!([{"name":"outer","kind":12,"range":range(2,5),"selectionRange":range(2,3),"children":[{"name":"inner","kind":12,"range":range(3,5),"selectionRange":range(4,5)}]}]));
    assert_eq!(
        p.doc()
            .symbols()
            .iter()
            .map(|s| (s.range.clone(), s.selection.clone()))
            .collect::<Vec<_>>(),
        [(5..9, 5..6), (7..9, 8..9)]
    );
    p.reply(hints,json!([{"position":{"line":0,"character":5},"label":"end"},{"position":{"line":0,"character":3},"label":"first"}]));
    assert_eq!(
        p.doc()
            .hints()
            .iter()
            .map(InlayHintEntry::anchor)
            .collect::<Vec<_>>(),
        [10, 7]
    );
}

#[test]
fn independent_clients_reject_foreign_replies_and_delayed_edits_with_identical_ids() {
    let caps = json!({"textDocumentSync":2,"completionProvider":{},"renameProvider":true});
    let mut a = Peer::new(caps.clone());
    let mut b = LspClientState::new();
    b.initialize(None).unwrap();
    let response = |id: &JsonRpcId, result: Value| {
        from_value(json!({"jsonrpc":"2.0","id":id,"result":result})).unwrap()
    };
    let gen_b = b.connection_gen();
    assert_ne!(gen_b, a.client.connection_gen());
    assert!(matches!(
        b.receive(
            &a.store,
            gen_b,
            response(&JsonRpcId::Number(1), json!({"capabilities":caps}))
        )
        .unwrap(),
        Some(LspEvent::Initialized)
    ));
    b.did_open(&a.store, a.uri.clone(), a.key, "fret").unwrap();
    let id = a.request(Completion);
    assert_eq!(
        b.request(
            &a.uri,
            Completion,
            json!({"position":{"line":0,"character":3}})
        )
        .unwrap(),
        id
    );
    let items = json!([{"label":"foo"}]);
    assert!(
        b.receive(
            &a.store,
            a.client.connection_gen(),
            response(&id, items.clone())
        )
        .unwrap()
        .is_none()
    );
    let Some(LspEvent::Response(_, result)) = b
        .receive(&a.store, gen_b, response(&id, items.clone()))
        .unwrap()
    else {
        panic!()
    };
    let LspResult::Completion(batch) = *result else {
        panic!()
    };
    assert!(b.is_completion_batch_valid(&batch));
    assert!(!a.client.is_completion_batch_valid(&batch));
    assert!(matches!(a.reply(id, items), LspEvent::Response(..)));
    let id = a.request(Rename);
    assert_eq!(b.request(&a.uri, Rename, json!({})).unwrap(), id);
    let rename = json!({"changes":{"file:///one.fret":[{"range":range(2,3),"newText":"z"}]}});
    assert!(matches!(
        b.receive(&a.store, gen_b, response(&id, rename.clone()))
            .unwrap(),
        Some(LspEvent::Response(..))
    ));
    let LspEvent::Response(ctx, result) = a.reply(id, rename) else {
        panic!()
    };
    let LspResult::Rename(edit) = *result else {
        panic!()
    };
    assert!(matches!(
        b.apply_response_edit(&mut a.store, &ctx, &edit),
        Err(WorkspaceEditError::RevisionMismatch(_))
    ));
    assert_eq!(a.store.document(a.key).unwrap().rope(), &"😀abc");
    a.client
        .apply_response_edit(&mut a.store, &ctx, &edit)
        .unwrap();
    assert_eq!(a.store.document(a.key).unwrap().rope(), &"😀zbc");
}

#[test]
fn same_text_resync_reconciles_projections_from_intermediate_live_edit() {
    let mut p = Peer::with_text(
        json!({"inlayHintProvider":true,"codeLensProvider":{}}),
        "abc",
    );
    let v = p.store.open_view(p.key).unwrap();
    let hint = p.request(InlayHint);
    let lens = p.request(CodeLens);
    p.lenses(lens, "retained");
    let changes = ChangeSet::from_edits(3, [TextEdit::insert(0, "x")]).unwrap();
    p.store
        .dispatch_transaction(
            p.key,
            Some(v),
            Transaction::new(changes, EditOrigin::UserInput, 0),
        )
        .unwrap();
    let msg = from_value(json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":{"uri":p.uri,"version":1,"diagnostics":[{"range":range(1,2),"message":"b"}]}})).unwrap();
    p.client
        .receive(&p.store, p.client.connection_gen(), msg)
        .unwrap()
        .unwrap();
    p.reply(
        hint,
        json!([{"label":"T","position":{"line":0,"character":1}}]),
    );
    assert_eq!(p.doc().diagnostics().entries()[0].range, 2..3);
    assert_eq!(p.doc().hints()[0].anchor(), 2);
    p.store
        .execute_command(v, core::CommandId::Undo, 0)
        .unwrap();
    assert_eq!(p.store.document(p.key).unwrap().rope(), &"abc");
    p.client
        .resync_from_store(p.uri.as_str(), &p.store)
        .unwrap();
    assert_eq!(p.doc().diagnostics().entries()[0].range, 1..2);
    assert!(p.doc().hints().is_empty());
    assert_eq!(p.doc().lenses().len(), 1);
    assert_eq!(p.doc().lsp_version(), 1);
}

#[test]
fn delayed_hint_skips_equivalent_replacement_before_real_edit() {
    for prefix in ["", "x"] {
        let mut p = Peer::with_text(json!({"inlayHintProvider":true}), "abc");
        let original = p.doc().rope().id();
        let hint = p.request(InlayHint);
        if !prefix.is_empty() {
            let delta = insert(&mut p.store, p.key, prefix);
            p.client.did_change(&p.store, &p.uri, &delta).unwrap();
        } else {
            // The mapping baseline must advance even if the no-op leaves the log.
            p.store.set_revision_limits(p.key, 1, 4096).unwrap();
        }
        let len = 3 + prefix.len();
        for edit in [
            TextEdit::replace(prefix.len(), len, "abc"),
            TextEdit::insert(len, "!"),
        ] {
            let changes = ChangeSet::from_edits(len, [edit]).unwrap();
            let TransactionOutcome::Committed(delta) = p
                .store
                .dispatch_transaction(
                    p.key,
                    None,
                    Transaction::new(changes, EditOrigin::UserInput, 0),
                )
                .unwrap()
            else {
                panic!()
            };
            p.client.did_change(&p.store, &p.uri, &delta).unwrap();
        }
        let LspEvent::Response(ctx, _) = p.reply(
            hint,
            json!([{"label":"T","position":{"line":0,"character":1}}]),
        ) else {
            panic!()
        };
        assert_eq!(ctx.revision(), 0);
        assert_eq!(ctx.base_rope_snapshot().id(), original);
        assert_eq!(p.doc().hints()[0].anchor(), 1 + prefix.len());
    }
}

#[cfg(feature = "editor-view")]
#[test]
fn click_on_painted_row_never_accepts_a_replacement_batch() {
    let mut p = Peer::new(json!({"completionProvider":{}}));
    let first = p.batch(json!([{"label":"same","insertText":"A"}]));
    let key = p.store.open_view(p.key).unwrap();
    let store =
        editor::SharedEditorStore::new(std::cell::RefCell::new(std::mem::take(&mut p.store)));
    let mut v = editor::EditorView::from_store(store.clone(), key).unwrap();
    v.set_selection(editor::SelectionSet::caret(5));
    assert!(apply_completions(&mut v, first, ""));
    let mut cache = editor::TextLayoutCache::default();
    let mut list = fret_render::DrawList::new();
    let bounds = fret_render::Rect::new(0., 0., 500., 240.);
    v.paint(bounds, 1., &mut cache, &mut list);
    let r = v.snapshot().completion_bounds().unwrap();
    let id = p.request(Completion);
    let reply =
        from_value(json!({"jsonrpc":"2.0","id":id,"result":[{"label":"same","insertText":"B"}]}))
            .unwrap();
    let Some(LspEvent::Response(_, result)) = p
        .client
        .receive(&store.borrow(), p.client.connection_gen(), reply)
        .unwrap()
    else {
        panic!()
    };
    let LspResult::Completion(second) = *result else {
        panic!()
    };
    assert!(apply_completions(&mut v, second, ""));
    let point = [r.x + 3., r.y + 3.];
    for _ in 0..2 {
        let click = v.pointer_down(point, 1, Default::default(), 1, &mut cache);
        assert!(click.handled && click.needs_repaint && !click.selection_changed);
        assert_eq!(v.selection().primary().head, 5);
        assert_eq!(v.rope(), &"😀abc");
        assert!(v.last_commit_result().is_none() && v.completion().is_some());
    }
    v.pointer_move(point, &mut cache);
    assert!(
        v.pointer_down(point, 1, Default::default(), 1, &mut cache)
            .needs_repaint
    );
    assert_eq!(v.rope(), &"😀abc");
    list.clear();
    v.paint(bounds, 1., &mut cache, &mut list);
    assert!(
        v.pointer_down(point, 1, Default::default(), 2, &mut cache)
            .handled
    );
    assert_eq!(v.rope(), &"😀aBbc");
}

#[cfg(feature = "editor-view")]
#[test]
fn provider_expiry_revokes_clean_frame_and_wheel_authority() {
    for route in ["prepare", "wheel", "click"] {
        let (mut v, batch, mut client) = completion_view(json!([{"label":"one"},{"label":"two"}]));
        assert!(apply_completions(&mut v, batch, ""));
        let mut cache = editor::TextLayoutCache::default();
        let bounds = fret_render::Rect::new(0., 0., 500., 240.);
        let generation = v.prepare_frame(bounds, &mut cache).layout_generation();
        let frame = v.prepare_frame(bounds, &mut cache);
        assert_eq!(frame.layout_generation(), generation);
        let r = frame.completion_bounds().unwrap();
        let point = [r.x + 3., r.y + 3.];
        client.invalidate_provider(&"file:///one.fret".parse().unwrap());
        match route {
            "prepare" => {
                v.prepare_frame(bounds, &mut cache);
            }
            "wheel" => assert_eq!(v.scroll_at(point, [0., 10.]), [0., 10.]),
            _ => {
                let click = v.pointer_down(point, 1, Default::default(), 1, &mut cache);
                assert!(click.handled && click.needs_repaint && !click.selection_changed);
                assert_eq!(v.selection().primary().head, 5);
            }
        }
        assert!(v.completion().is_none());
        assert!(v.snapshot().completion_bounds().is_none());
        assert_eq!(v.rope(), &"😀abc");
    }
}

#[cfg(feature = "editor-view")]
#[test]
fn mixed_length_lenses_preserve_the_last_cache_byte_on_warmed_repaints() {
    let mut v = editor::EditorView::from_text(&"line\n".repeat(40));
    let entries: Vec<_> = (0..31)
        .map(|i| format!("{i:02}{}", "x".repeat(1022)))
        .chain(["y".repeat(1023), "zz".into(), "q".into()])
        .enumerate()
        .map(|(i, title)| {
            let mut entry = CodeLensEntry::default();
            entry.range = i * 5..i * 5 + 1;
            entry.command = Some(from_value(json!({"title":title,"command":"run"})).unwrap());
            entry
        })
        .collect();
    let handle = CodeLensLayer::install(&mut v, &entries, 1).unwrap();
    let mut cache = editor::TextLayoutCache::default();
    let mut list = fret_render::DrawList::new();
    let mut repaint = || {
        for height in [2400., 2401.] {
            list.clear();
            v.paint(
                fret_render::Rect::new(0., 0., 640., height),
                1.,
                &mut cache,
                &mut list,
            );
            assert_eq!(v.snapshot().overlay_hits().len(), 34);
            assert_eq!(handle.cache_usage(), (33, 32768));
        }
    };
    repaint();
    repaint();
    assert_eq!(allocation_counter::measure(repaint).bytes_total, 0);
    let old = v.snapshot().overlay_hits()[0].action();
    assert!(handle.command(old).is_some());
    v.set_protected(true);
    assert_eq!(handle.command(old), None);
    assert!(v.snapshot().overlay_hits().is_empty());
}

#[cfg(feature = "editor-view")]
#[test]
fn wheel_before_importing_host_approval_preserves_the_committed_snippet() {
    let mut p = Peer::new(json!({"completionProvider":{}}));
    p.client.did_close(&p.uri).unwrap();
    p.key = p.store.open_document("😀abc", SettlementMode::HostSettled);
    p.client
        .did_open(&p.store, p.uri.clone(), p.key, "fret")
        .unwrap();
    let batch = p.batch(json!([{"label":"f","insertText":"f(${1:x})$0","insertTextFormat":2}]));
    let key = p.store.open_view(p.key).unwrap();
    let store = editor::SharedEditorStore::new(std::cell::RefCell::new(p.store));
    let mut v = editor::EditorView::from_store(store.clone(), key).unwrap();
    v.set_selection(editor::SelectionSet::caret(5));
    assert!(apply_completions(&mut v, batch, ""));
    let mut cache = editor::TextLayoutCache::default();
    let bounds = fret_render::Rect::new(0., 0., 500., 240.);
    let r = v
        .prepare_frame(bounds, &mut cache)
        .completion_bounds()
        .unwrap();
    let TransactionOutcome::Proposed(proposal) = v.commit_completion_with_outcome(0).unwrap()
    else {
        panic!()
    };
    store
        .borrow_mut()
        .settle_host_proposal(
            proposal.proposal_id(),
            editor::HostSettlementDecision::Applied {
                canonical: proposal.changes().clone(),
                revision: 1,
            },
        )
        .unwrap();
    assert_eq!(v.scroll_at([r.x + 3., r.y + 3.], [0., 10.]), [0., 10.]);
    assert!(v.snapshot().completion_bounds().is_none());
    v.cancel_pending_host_proposals();
    assert!(matches!(
        v.last_commit_result(),
        Some(Ok(TransactionOutcome::Committed(_)))
    ));
    assert!(v.snippet_active());
    assert_eq!(v.selection().primary().range(), 7..8);
}

fn delete_b(p: &mut Peer) -> core::ViewKey {
    let view = p.store.open_view(p.key).unwrap();
    let len = p.store.document(p.key).unwrap().rope().len_bytes();
    let changes = ChangeSet::from_edits(len, [TextEdit::delete(len - 2, len - 1)]).unwrap();
    p.store
        .dispatch_transaction(
            p.key,
            Some(view),
            Transaction::new(changes, EditOrigin::UserInput, 10)
                .with_history(core::HistoryPolicy::RecordSeparate),
        )
        .unwrap();
    view
}

#[test]
fn undo_deletion_restores_the_server_point_and_deleted_span() {
    let mut p = Peer::with_text(json!({}), "abc");
    let view = delete_b(&mut p);
    let msg = from_value(
        json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics",
        "params":{"uri":p.uri,"version":1,"diagnostics":[
            {"range":range(1,1),"message":"point"},
            {"range":range(1,2),"message":"b","data":{"id":7}}
        ]}}),
    )
    .unwrap();
    p.client
        .receive(&p.store, p.client.connection_gen(), msg)
        .unwrap()
        .unwrap();
    assert_eq!(p.doc().diagnostics().entries().len(), 1);
    p.store
        .execute_command(view, core::CommandId::Undo, 20)
        .unwrap();
    p.client
        .resync_from_store(p.uri.as_str(), &p.store)
        .unwrap();
    let entries = p.doc().diagnostics().entries();
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].range, 1..1);
    assert!(entries[0].origin_zero_width);
    assert_eq!(entries[1].range, 1..2);
    assert_eq!(entries[1].data, Some(json!({"id":7})));
    assert_eq!(entries[1].version, Some(1));
}

#[test]
fn delayed_hint_maps_the_prefix_before_a_delete_undo_resync() {
    for evict in [false, true] {
        let mut p = Peer::with_text(json!({"inlayHintProvider":true}), "abc");
        let hint = p.request(InlayHint);
        p.edit();
        if evict {
            p.store.set_revision_limits(p.key, 2, 4096).unwrap();
        }
        let view = delete_b(&mut p);
        assert_eq!(p.store.document(p.key).unwrap().rope(), &"xac");
        p.store
            .execute_command(view, core::CommandId::Undo, 20)
            .unwrap();
        p.client
            .resync_from_store(p.uri.as_str(), &p.store)
            .unwrap();
        assert_eq!(p.doc().rope(), &"xabc");
        let event = p.reply(
            hint,
            json!([{"label":"T","position":{"line":0,"character":1}}]),
        );
        if evict {
            assert!(p.doc().needs_resync(InlayHint));
            assert!(p.doc().hints().is_empty());
        } else {
            assert!(matches!(event, LspEvent::Response(..)));
            assert_eq!(p.doc().hints()[0].anchor(), 2);
        }
    }
}

#[test]
fn delayed_hint_composes_multiple_prefixes_and_a_final_live_edit_within_budget() {
    let snapshot_bytes = "file:///one.fret".len() + 3;
    for budget in [snapshot_bytes, 4096] {
        let mut limits = LspClientConfig::default();
        limits.max_snapshot_bytes = budget;
        let mut p = Peer::with_config(json!({"inlayHintProvider":true}), "abc", limits);
        let hint = p.request(InlayHint);
        p.store.set_revision_limits(p.key, 3, 4096).unwrap();
        for _ in 0..2 {
            p.edit();
            let view = delete_b(&mut p);
            p.store
                .execute_command(view, core::CommandId::Undo, 20)
                .unwrap();
            p.client
                .resync_from_store(p.uri.as_str(), &p.store)
                .unwrap();
            assert!(p.client.pending_usage().1 <= budget);
        }
        p.edit();
        let event = p.reply(
            hint,
            json!([{"label":"T","position":{"line":0,"character":1}}]),
        );
        if budget == snapshot_bytes {
            assert!(matches!(event, LspEvent::DiscardedStale { .. }));
            assert!(p.doc().needs_resync(InlayHint));
        } else {
            assert!(matches!(event, LspEvent::Response(..)));
            assert_eq!(p.doc().hints()[0].anchor(), 4);
        }
        assert_eq!(p.client.pending_usage(), (0, 0));
    }
}

#[cfg(feature = "editor-view")]
#[test]
fn protected_input_revokes_snapshot_completion_and_rejects_reinstallation() {
    for key in [editor::IdeKey::Tab, editor::IdeKey::Enter] {
        let (mut v, batch, _client) = completion_view(json!([{"label":"secret"}]));
        let session = completion_session(&v, batch, "").unwrap();
        v.start_completion(session.clone());
        let installed = v.completion().unwrap().clone();
        let bounds = fret_render::Rect::new(0., 0., 500., 240.);
        assert!(
            v.prepare_frame(bounds, &mut editor::TextLayoutCache::default())
                .completion_bounds()
                .is_some()
        );
        v.set_protected(true);
        assert!(v.snapshot().completion_bounds().is_none());
        assert!(v.completion().is_none());
        v.start_completion(session);
        assert!(!v.handle_ide_key(key, 1, 0).unwrap());
        assert!(v.completion().is_none());
        v.set_protected(false);
        v.start_completion(installed);
        assert!(v.completion().is_none());
        assert_eq!(v.rope(), &"😀abc");
    }
}

#[cfg(feature = "editor-view")]
#[test]
fn warmed_lens_boundary_scroll_reuses_the_33rd_paragraph() {
    let mut v = editor::EditorView::from_text("line");
    let entries: Vec<_> = (0..33)
        .map(|i| {
            let mut entry = CodeLensEntry::default();
            let title = format!("{i:02}{}", "x".repeat(1022));
            entry.command = Some(from_value(json!({"title":title,"command":"run"})).unwrap());
            entry
        })
        .collect();
    let handle = CodeLensLayer::install(&mut v, &entries, 1).unwrap();
    let mut cache = editor::TextLayoutCache::default();
    let mut list = fret_render::DrawList::new();
    let bounds = fret_render::Rect::new(0., 0., 640., 640.);
    let mut scroll = || {
        for (offset, count) in [(0., 32), (1., 33)] {
            v.set_scroll(0., offset);
            list.clear();
            v.paint(bounds, 1., &mut cache, &mut list);
            assert_eq!(v.snapshot().overlay_hits().len(), count);
            assert_eq!(handle.cache_usage(), (32, 32768));
        }
    };
    scroll();
    scroll();
    assert_eq!(allocation_counter::measure(scroll).bytes_total, 0);
}
