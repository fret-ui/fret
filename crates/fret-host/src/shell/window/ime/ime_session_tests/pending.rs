use super::*;
use crate::session::HostApp;
use fret_editor::{HostSettlementDecision, TransactionOutcome};

#[test]
fn pending_commit_fences_dependent_edits_until_approval_or_veto_is_published() {
    for approve in [true, false] {
        let (mut ui, mut text, mut app, node) = hosted_linked_editor();
        app.defer_settlement();
        let mut cache = ImeCache::default();
        let platform = FakeWindow::default();
        let mapping = SurfaceCoordinates::new([240, 80], 1., 1.).mapping();
        let publish = |cache: &mut ImeCache, ui: &HostedSurface, text: &mut TextLayoutCache| {
            cache.settle_target(
                Some((SURFACE, ui)),
                ime_query_for(ui, text),
                mapping,
                &platform,
            );
        };
        publish(&mut cache, &ui, &mut text);
        let initial = enable(&mut cache, &mut ui);
        let mark = ime_input(Ime::Preedit("拼".into(), None)).unwrap();
        assert_eq!(
            initial.apply_ime_input(&mut ui, &mut app, &mut text, &mark, &[]),
            Some(TextInputOutcome::Applied)
        );
        let stamp = cache.stamp(SURFACE, &ui).unwrap();
        let commit = InputEvent::TextCommit("q".into());
        let queued = crate::text_surface::ime_request(ui.custom_ime().unwrap(), &commit).unwrap();
        assert_eq!(
            stamp.apply_ime_input(&mut ui, &mut app, &mut text, &commit, &[]),
            Some(TextInputOutcome::Pending)
        );
        assert!(app.0.has_pending_host_proposals());
        assert_eq!(
            app.custom_text_input(SURFACE, &mut ui, node, queued),
            Err(fret_core::text::TextInputError::Rejected)
        );
        assert!(cache.stamp(SURFACE, &ui).is_none());
        assert!(
            stamp
                .apply_ime_input(&mut ui, &mut app, &mut text, &commit, &[])
                .is_none()
        );
        assert!(cache.validate_target(Some((SURFACE, &mut ui)), |_| true));
        cache.finish_event_batch();
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        publish(&mut cache, &ui, &mut text);
        let p = ui.custom_ime().unwrap();
        assert!(p.pending);
        assert!(crate::text_surface::ime_request(p, &commit).is_none());
        assert!(cache.admit_event(SURFACE, &ui, &Ime::Enabled).is_none());
        let Some(Ok(TransactionOutcome::Proposed(proposal))) = app.0.last_commit_result() else {
            panic!("proposal lost during native teardown")
        };
        let decision = if approve {
            HostSettlementDecision::Applied {
                canonical: proposal.changes().clone(),
                revision: proposal.base_revision() + 1,
            }
        } else {
            HostSettlementDecision::Rejected
        };
        app.0
            .settle_host_proposal(proposal.proposal_id(), decision)
            .unwrap();
        assert!(ImeTarget::current(SURFACE, &ui).is_none());
        app.sync_custom_ime(SURFACE, &mut ui, &mut text);
        publish(&mut cache, &ui, &mut text);
        let next = enable(&mut cache, &mut ui);
        assert_ne!(next.ime_session_epoch, initial.ime_session_epoch);
        assert!(!cache.matches_owner(stamp, &ui));
        let p = ui.custom_ime().unwrap();
        assert!(!p.pending);
        assert_eq!(p.surrounding_text(), if approve { "q|q" } else { "x|x" });
    }
}

#[test]
fn pending_surrounding_delete_consumes_the_excerpt_once() {
    let (mut ui, mut text, mut app, _) = hosted_linked_editor();
    app.defer_settlement();
    let mut cache = ImeCache::default();
    cache.settle_target(
        Some((SURFACE, &ui)),
        ime_query_for(&ui, &mut text),
        SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
        &FakeWindow::default(),
    );
    enable(&mut cache, &mut ui);
    assert!(
        cache.delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 0, 1)
            == Some(NativeInputResult::invalidate(TextInputOutcome::Pending))
    );
    assert!(cache.surrounding.is_none());
    assert!(
        cache
            .delete_published_surrounding(SURFACE, &mut ui, &mut app, &mut text, 0, 1)
            .is_none()
    );
    assert!(
        cache
            .admit_event(SURFACE, &ui, &Ime::Commit("stale".into()))
            .is_none()
    );
    assert!(ui.custom_ime().unwrap().pending);
    assert!(app.0.has_pending_host_proposals());
}
