//! Live transport in the server's test layer only.
#![forbid(unsafe_code)]
use fret_editor_lsp::{
    editor::{
        ChangeSet, EditOrigin, EditorView, SettlementMode, SharedEditorStore, TextEdit,
        Transaction, TransactionOutcome,
    },
    ls_types::Uri,
    *,
};
use serde_json::{Value, json};
use std::{process::ExitCode, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};
struct Peer {
    io: DuplexStream,
    framer: LspFramer,
    state: LspClientState,
    store: SharedEditorStore,
    uri: Uri,
    diagnostics: Vec<Value>,
    diagnostic_version: Option<i32>,
    saved: Option<i32>,
}
impl Peer {
    async fn flush(&mut self) {
        let mut bytes = vec![];
        for msg in self.state.take_outbound() {
            if let JsonRpcMessage::Notification(n) = &msg
                && n.method == "textDocument/didChange"
            {
                assert!(n.params.as_ref().unwrap()["contentChanges"][0]["range"].is_object());
            }
            if let JsonRpcMessage::Notification(n) = &msg
                && n.method == "textDocument/didSave"
            {
                let params = n.params.as_ref().unwrap();
                assert_eq!(params["textDocument"]["uri"], json!(self.uri));
                assert_eq!(
                    params.get("text").is_some(),
                    self.state.capabilities().save_text
                );
                assert!(self.saved.replace(self.doc().lsp_version()).is_none());
            }
            encode_frame(&msg, &mut bytes).unwrap();
        }
        self.io.write_all(&bytes).await.unwrap();
    }
    async fn raw(&mut self) -> JsonRpcMessage {
        self.flush().await;
        loop {
            if let Some(m) = self.framer.next_message().unwrap() {
                return m;
            }
            let mut buf = [0; 4096];
            let n = self.io.read(&mut buf).await.unwrap();
            assert_ne!(n, 0);
            self.framer.push_bytes(&buf[..n]);
        }
    }
    async fn event(&mut self) -> LspEvent {
        loop {
            let m = self.raw().await;
            let diagnostics = match &m {
                JsonRpcMessage::Notification(n)
                    if n.method == "textDocument/publishDiagnostics" =>
                {
                    let params = n.params.as_ref().unwrap();
                    assert_eq!(params["uri"], json!(self.uri));
                    Some(params.clone())
                }
                _ => None,
            };
            if let Some(e) = self
                .state
                .receive(&self.store.borrow(), self.state.connection_gen(), m)
                .unwrap()
            {
                if matches!(e, LspEvent::Diagnostics(_)) {
                    let mut params = diagnostics.unwrap();
                    self.diagnostic_version =
                        serde_json::from_value(params["version"].take()).unwrap();
                    assert_eq!(self.diagnostic_version, Some(self.doc().lsp_version()));
                    self.diagnostics =
                        serde_json::from_value(params["diagnostics"].take()).unwrap();
                }
                return e;
            }
        }
    }
    async fn request(&mut self, c: LspCapability, params: Value) -> LspResult {
        self.request_with_context(c, params).await.1
    }
    async fn request_with_context(
        &mut self,
        c: LspCapability,
        params: Value,
    ) -> (Box<LspRequestContext>, LspResult) {
        let id = self.state.request(&self.uri, c, params).unwrap();
        loop {
            match self.event().await {
                LspEvent::Response(ctx, result) => {
                    assert_eq!(ctx.request_id(), &id);
                    return (ctx, *result);
                }
                LspEvent::Diagnostics(_) => {}
                e => panic!("{c:?}: {e:?}"),
            }
        }
    }
    fn doc(&self) -> &OpenDocument {
        self.state.document(&self.uri).unwrap()
    }
    fn sync(&mut self, out: &TransactionOutcome) {
        let TransactionOutcome::Committed(delta) = out else {
            panic!("{out:?}")
        };
        self.state
            .did_change(&self.store.borrow(), &self.uri, delta)
            .unwrap();
    }
}
#[tokio::test]
async fn live_editor_protocol() {
    tokio::time::timeout(Duration::from_secs(30), exercise())
        .await
        .unwrap();
}
async fn exercise() {
    use LspCapability::*;
    let dir = tempfile::tempdir().unwrap();
    let root = Uri::from_file_path(dir.path()).unwrap();
    let file = dir.path().join("main.fret");
    let uri = Uri::from_file_path(&file).unwrap();
    let source = "@fret(1)\r\ntokens T { bg: Color = #fff }\r\ncomponent Card(title: String) {\r\n    text(title)\r\n}\r\nexport component Main() {\r\n    col {\r\n        row(bg: $T.bg)\r\n        /* 🦊 */ Card(title: \"Example\")\r\n    }\r\n}\r\n";
    std::fs::write(&file, source).unwrap();
    let store = SharedEditorStore::default();
    let key = store
        .borrow_mut()
        .open_document(source, SettlementMode::Standalone);
    let view_key = store.borrow_mut().open_view(key).unwrap();
    let mut view = EditorView::from_store(store.clone(), view_key).unwrap();
    let (io, server) = tokio::io::duplex(65536);
    let (input, output) = tokio::io::split(server);
    let task = tokio::spawn(fret_lsp::serve(input, output));
    let mut p = Peer {
        io,
        framer: Default::default(),
        state: Default::default(),
        uri: uri.clone(),
        store: store.clone(),
        diagnostics: vec![],
        diagnostic_version: None,
        saved: None,
    };
    p.state.initialize(Some(&root)).unwrap();
    assert!(matches!(p.event().await, LspEvent::Initialized));
    let caps = p.state.capabilities();
    assert!(
        caps.save
            && caps.rename
            && caps.prepare_rename
            && caps.semantic_tokens_range
            && !caps.semantic_tokens_delta
    );
    let legend = caps.semantic_tokens_legend.as_ref().unwrap();
    assert_eq!(
        (legend.token_types.len(), legend.token_modifiers.len()),
        (18, 5)
    );
    p.state
        .did_open(&store.borrow(), uri.clone(), key, "fret")
        .unwrap();
    assert!(matches!(p.event().await, LspEvent::Diagnostics(_)));
    assert!(p.diagnostics.is_empty(), "{:?}", p.diagnostics);
    let pos = |b| byte_to_lsp_position(view.rope(), b);
    let site = pos(source.rfind("Card").unwrap() + 1);
    let at = json!({"position":site});
    let all = byte_range_to_lsp_range(view.rope(), 0..source.len());
    let completion = json!({"position":pos(source.rfind("bg:").unwrap()+1)});
    let LspResult::Completion(items) = p.request(Completion, completion).await else {
        panic!()
    };
    assert!(items.iter().any(|i| i.label == "bg"));
    let caret = source.rfind("bg:").unwrap() + 1;
    let bg = items.iter().find(|i| i.label == "bg").unwrap();
    let Some(ls_types::CompletionTextEdit::Edit(e)) = &bg.text_edit else {
        panic!("{bg:?}")
    };
    assert_eq!(
        lsp_range_to_byte_range(view.rope(), e.range),
        caret - 1..caret + 1
    );
    view.set_selection(editor::SelectionSet::caret(caret));
    assert!(apply_completions(&mut view, items, "b"));
    assert!(view.completion().unwrap().selected().is_some());
    let menu = view.completion().unwrap();
    let row = (0..menu.matches().len())
        .find(|&i| menu.item(i).unwrap().label == "bg")
        .unwrap();
    for _ in 0..row {
        assert!(view.handle_ide_key(editor::IdeKey::Down, 1, 0).unwrap());
    }
    assert!(view.handle_ide_key(editor::IdeKey::Enter, 1, 0).unwrap());
    assert_eq!(view.rope(), &source);
    assert_eq!(view.selection().primary().head, caret + 1);
    p.sync(&view.take_last_commit_result().unwrap().unwrap());
    assert_eq!(p.doc().lsp_version(), 1);
    let LspResult::Hover(h, _) = p.request(Hover, at.clone()).await else {
        panic!()
    };
    assert!(format!("{:?}", hover_card(&h)).contains("Card"));
    assert!(matches!(
        p.request(DocumentSymbol, json!({})).await,
        LspResult::Published
    ));
    let scopes = scope_headers(view.rope(), p.doc().symbols());
    assert!(scopes.headers().any(|s| s.header_line == 2));
    view.set_scope_headers(Some(scopes));
    let LspResult::Locations(defs) = p.request(Definition, at.clone()).await else {
        panic!()
    };
    assert_eq!(
        defs[0].1.as_ref().unwrap().start,
        source.find("Card").unwrap()
    );
    let LspResult::Locations(refs) = p
        .request(
            References,
            json!({"position":site,"context":{"includeDeclaration":true}}),
        )
        .await
    else {
        panic!()
    };
    assert!(refs.len() >= 2);
    p.request(InlayHint, json!({"range":all})).await;
    apply_inlay_hints(&mut view, p.doc().hints());
    assert!(
        view.inlay_hints()
            .iter()
            .any(|h| h.visual.label.contains("fs_simple"))
    );
    let LspResult::Highlights(full) = p.request(SemanticTokensFull, json!({})).await else {
        panic!()
    };
    assert!(
        full.iter()
            .any(|s| s.span.start == source.find("Card").unwrap())
    );
    let sub = byte_range_to_lsp_range(view.rope(), 0..source.find("export").unwrap());
    let LspResult::Highlights(range) = p.request(SemanticTokensRange, json!({"range":sub})).await
    else {
        panic!()
    };
    assert!(!range.is_empty() && range.len() < full.len());
    assert!(
        range.iter().eq(full
            .iter()
            .filter(|s| s.span.start < source.find("export").unwrap()))
    );
    assert!(matches!(
        p.request(PrepareRename, at).await,
        LspResult::PrepareRename(Some(_))
    ));
    let (ctx, LspResult::Rename(edit)) = p
        .request_with_context(Rename, json!({"position":site,"newName":"Tile"}))
        .await
    else {
        panic!()
    };
    let receipt = p
        .state
        .apply_response_edit(&mut store.borrow_mut(), &ctx, &edit)
        .unwrap();
    let TransactionOutcome::Committed(rename) = &receipt.outcomes()[0] else {
        panic!()
    };
    assert_eq!(rename.transaction().changes().edits().count(), 2);
    p.sync(&receipt.outcomes()[0]);
    let renamed = source.replace("Card", "Tile");
    assert_eq!(p.doc().rope(), &renamed.as_str());
    assert!(matches!(p.event().await, LspEvent::Diagnostics(_)));
    assert!(p.diagnostics.is_empty());
    assert_eq!(p.diagnostic_version, Some(p.doc().lsp_version()));
    assert!(matches!(
        p.request(DocumentSymbol, json!({})).await,
        LspResult::Published
    ));
    let symbol = p.doc().symbols().iter().find(|s| s.name == "Tile").unwrap();
    assert_eq!(symbol.selection.start, renamed.find("Tile").unwrap());
    let LspResult::Locations(defs) = p.request(Definition, json!({"position":site})).await else {
        panic!()
    };
    assert_eq!(
        defs[0].1,
        Some(renamed.find("Tile").unwrap()..renamed.find("Tile").unwrap() + 4)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
    std::fs::write(file, &renamed).unwrap();
    p.state.did_save(&uri).unwrap();
    p.flush().await;
    assert_eq!(p.saved, Some(p.doc().lsp_version()));
    assert!(matches!(
        p.request(DocumentSymbol, json!({})).await,
        LspResult::Published
    ));
    assert_eq!(p.diagnostic_version, Some(p.doc().lsp_version()));
    assert!(p.diagnostics.is_empty());
    let broken = "@fret(1)\nenum Variant { Solid, Ghost }\nstate variant: Variant = Variant::solid\nexport component Main() { row() }\n";
    let changes =
        ChangeSet::from_edits(renamed.len(), [TextEdit::replace(0, renamed.len(), broken)])
            .unwrap();
    let out = store
        .borrow_mut()
        .dispatch_transaction(
            key,
            None,
            Transaction::new(changes, EditOrigin::UserInput, 2),
        )
        .unwrap();
    p.sync(&out);
    assert!(matches!(p.event().await, LspEvent::Diagnostics(_)));
    view.prepare_frame(Default::default(), &mut editor::TextLayoutCache::default());
    apply_diagnostics(&mut view, p.doc().diagnostics());
    assert!(!view.overview_markers().is_empty());
    let issue = p
        .diagnostics
        .iter()
        .find(|d| d["code"] == "authoring.unknown-enum-case")
        .unwrap();
    let params = json!({"range":issue["range"],"context":{"diagnostics":[issue]}});
    let LspResult::CodeAction(actions) = p.request(CodeAction, params).await else {
        panic!()
    };
    let ls_types::CodeActionOrCommand::CodeAction(a) = &actions[0] else {
        panic!()
    };
    assert!(a.edit.is_some() && !quick_fix(a, 1).title.is_empty());
    let old_version = p.doc().lsp_version();
    p.state.did_close(&uri).unwrap();
    let clear = p.raw().await;
    let JsonRpcMessage::Notification(n) = &clear else {
        panic!("{clear:?}")
    };
    assert_eq!(n.method, "textDocument/publishDiagnostics");
    let params = n.params.as_ref().unwrap();
    assert_eq!(params["uri"], json!(uri));
    assert!(params["version"].is_null());
    assert_eq!(params["diagnostics"], json!([]));
    p.state
        .did_open(&store.borrow(), uri.clone(), key, "fret")
        .unwrap();
    assert_eq!(p.doc().lsp_version(), old_version + 1);
    assert!(matches!(p.event().await, LspEvent::Diagnostics(_)));
    assert!(!p.doc().diagnostics().entries().is_empty());
    assert!(
        p.state
            .receive(&store.borrow(), p.state.connection_gen(), clear)
            .unwrap()
            .is_none()
    );
    assert!(!p.doc().diagnostics().entries().is_empty());
    p.state.did_close(&uri).unwrap();
    let JsonRpcMessage::Notification(clear) = p.raw().await else {
        panic!()
    };
    assert_eq!(clear.params.unwrap()["diagnostics"], json!([]));
    p.state.shutdown().unwrap();
    assert!(matches!(p.event().await, LspEvent::Shutdown));
    p.flush().await;
    p.io.shutdown().await.unwrap();
    assert_eq!(task.await.unwrap(), ExitCode::SUCCESS);
}
