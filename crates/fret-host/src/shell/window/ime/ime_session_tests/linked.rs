use super::*;
use crate::TextSurfaceHostBridge;
use fret_editor::{CompletionItem, CompletionSession, EditorView, SelectionRange, SelectionSet};
pub(in crate::session::window::ime) struct LinkedApp(
    pub(in crate::session::window::ime) EditorView,
    pub(in crate::session::window::ime) TextSurfaceHostBridge,
    bool,
);
impl LinkedApp {
    pub(in crate::session::window::ime) fn defer_settlement(&mut self) {
        self.2 = true;
    }
}
impl crate::session::HostApp for LinkedApp {
    fn custom_text_input(
        &mut self,
        _: SurfaceId,
        _: &mut HostedSurface,
        _: NodeId,
        req: fret_core::text::TextInputRequest,
    ) -> Result<TextInputOutcome, fret_core::text::TextInputError> {
        let outcome = self.1.apply_input(&mut self.0, req)?;
        if !self.2
            && let Some(Ok(fret_editor::TransactionOutcome::Proposed(p))) =
                self.0.last_commit_result()
        {
            let decision = fret_editor::HostSettlementDecision::Applied {
                canonical: p.changes().clone(),
                revision: p.base_revision() + 1,
            };
            self.0
                .settle_host_proposal(p.proposal_id(), decision)
                .map_err(|_| fret_core::text::TextInputError::Rejected)?;
            return Ok(TextInputOutcome::Applied);
        }
        Ok(outcome)
    }
    fn sync_custom_ime(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        text: &mut fret_core::text::TextLayoutCache,
    ) {
        self.0
            .prepare_frame(fret_render::Rect::new(0., 0., 240., 80.), text);
        self.1.sync_ime(ui, &mut self.0, (0., 0.));
    }
}
pub(in crate::session::window::ime) fn linked_editor(
    primary: usize,
) -> (HostedSurface, TextLayoutCache, LinkedApp, NodeId) {
    let (mut ui, mut text, _) = editors_with_text("");
    let node = ui
        .tree
        .spawn_child(
            ui.root,
            NodeKind::Box,
            NodeStyle::default().with(|s| s.focus_mode = FocusMode::All),
        )
        .unwrap();
    ui.tree.set_focus(Some(node));
    let mut v = EditorView::from_text("|");
    v.attach_input(TextTargetStamp::new(
        9,
        1,
        ui.tree.seat_stamp(SeatId::PRIMARY),
    ));
    v.set_selection(SelectionSet::from_ranges(
        [SelectionRange::caret(0), SelectionRange::caret(1)],
        primary,
        v.rope(),
    ));
    v.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("demo", "${1:x}$0")],
        "",
    ));
    v.commit_completion_with_outcome(1).unwrap();
    let mut bridge = TextSurfaceHostBridge::new(node);
    bridge.mount(&mut ui.tree);
    bridge.sync_focus(&mut ui.tree, ui.root, &mut v);
    let mut app = LinkedApp(v, bridge, false);
    app.sync_custom_ime(SURFACE, &mut ui, &mut text);
    (ui, text, app, node)
}
pub(in crate::session::window::ime) fn hosted_linked_editor()
-> (HostedSurface, TextLayoutCache, LinkedApp, NodeId) {
    use fret_core::text::TextInputTarget;
    use fret_editor::{
        CompletionItem, CompletionSession, EditorStore, EditorView, HostSettlementDecision,
        SettlementMode, TransactionOutcome,
    };
    let (mut ui, mut cache, mut app, node) = linked_editor(0);
    let surface = crate::SurfaceId::ROOT;
    let mut store = EditorStore::new();
    let d = store.open_document("", SettlementMode::HostSettled);
    let key = store.open_view(d).unwrap();
    let mut view =
        EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key).unwrap();
    view.attach_input(app.0.input_status().stamp().target);
    view.start_completion(CompletionSession::new(
        vec![CompletionItem::snippet("x", "${1:x}|$1$0")],
        "",
    ));
    let TransactionOutcome::Proposed(p) = view.commit_completion_with_outcome(1).unwrap() else {
        panic!()
    };
    view.settle_host_proposal(
        p.proposal_id(),
        HostSettlementDecision::Applied {
            canonical: p.changes().clone(),
            revision: 1,
        },
    )
    .unwrap();
    app.0 = view;
    app.sync_custom_ime(surface, &mut ui, &mut cache);
    (ui, cache, app, node)
}
