use super::*;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_platform_linux::LinuxImeCapabilities;
use fret_platform_linux::{LinuxImeCommand as C, LinuxImeEvent as E};

impl ImeCache {
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn settle_linux(
        &mut self,
        active: Option<(SurfaceId, &HostedSurface)>,
        target: Option<ImeTarget>,
        query: Option<ImeQuery>,
        mapping: SurfaceMapping,
        platform: &(impl PlatformWindowSeam + ?Sized),
    ) {
        let wayland = platform.supports_surrounding_text();
        let mut initial = None;
        let epoch = self.ime_session_epoch;
        self.sync_target(target, query, mapping, |update| {
            if let ImeUpdate::Enable(area) = update
                && wayland
                && let Some((surface, ui)) = active
                && let Some(target) = target
            {
                let Some(occupant) = ui.tree.occupant_id(target.owner.node) else {
                    return false;
                };
                let Some((_, doc_revision)) =
                    ImeTarget::resolve(surface, ui).filter(|(owner, _)| *owner == target)
                else {
                    return false;
                };
                let stamp = ImeSessionStamp {
                    surface,
                    occupant,
                    ime_session_epoch: epoch,
                    doc_revision,
                };
                initial = SurroundingSnapshot::new(stamp, ui);
                if let Some((snapshot, excerpt)) = &initial {
                    return platform
                        .ime_enable_with_surrounding(area, snapshot.update(excerpt.clone()));
                }
            }
            platform.ime_update(update)
        });
        self.occupant = active.and_then(|(_, ui)| ui.tree.occupant_id(self.target?.owner.node));
        let Some((surface, ui)) = active else { return };
        let Some(stamp) = self.stamp(surface, ui) else {
            return;
        };
        if let Some(previous) = self.linux.stamp() {
            if !previous.same_document(stamp)
                || previous != stamp && self.linux.composing()
                || WrittenInput::current(ui)
                    .is_none_or(|written| written.phase != self.linux_phase())
            {
                self.retire(|update| platform.ime_update(update));
                return;
            }
            self.linux.advance(previous, stamp);
        } else {
            // A fresh adapter cannot claim a composition started by another owner.
            if WrittenInput::current(ui).is_none_or(|p| p.phase != TextCompositionState::Idle) {
                return;
            }
            self.linux
                .enable(stamp, LinuxImeCapabilities::negotiate(wayland, false));
        }
        if self.linux.composing() || !self.linux.capabilities().surrounding_text() {
            return;
        }
        if let Some((mut snapshot, excerpt)) = initial {
            snapshot.stamp = stamp;
            self.linux.publish(stamp, excerpt, snapshot.selection);
            self.surrounding = Some(snapshot);
        } else {
            self.publish_surrounding(surface, ui, |update| platform.ime_update(update));
        }
    }

    pub(super) fn linux_input(&mut self, stamp: ImeSessionStamp, event: Ime) -> Option<InputEvent> {
        if self.linux_cancel_retry.is_some() {
            return None;
        }
        let event = match event {
            Ime::Enabled => E::Enabled,
            Ime::Disabled => E::Disabled,
            Ime::Commit(t) => E::Commit(t),
            Ime::Preedit(t, s) => E::Preedit(t, s),
            _ => return None,
        };
        match self.linux.handle(stamp, event)? {
            C::Commit(text) => Some(InputEvent::TextCommit(text.into())),
            C::ClearMarkedText => Some(InputEvent::ImePreedit {
                text: Default::default(),
                selection_utf16: None,
            }),
            C::SetMarkedText {
                text,
                selection_utf16,
            } => Some(InputEvent::ImePreedit {
                text: text.into(),
                selection_utf16: selection_utf16.map(|[a, b]| Utf16Range::new(a, b)),
            }),
            _ => None,
        }
    }
}
#[cfg(target_os = "linux")]
impl NativeWindow {
    pub(in crate::session) fn confirm_linux_write(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
        result: NativeInputResult,
    ) -> bool {
        self.ime.confirm_linux_write(stamp, ui, result)
    }
    pub(in crate::session) fn reject_linux_delete(&mut self) {
        self.ime.linux.reject_delete();
    }
}
impl ImeCache {
    pub(super) fn linux_phase(&self) -> TextCompositionState {
        if self.linux.awaiting_commit().is_some() {
            TextCompositionState::AwaitingCommit
        } else if self.linux.composing() {
            TextCompositionState::Marked
        } else {
            TextCompositionState::Idle
        }
    }
    fn confirm_linux_write(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
        result: NativeInputResult,
    ) -> bool {
        let Some(written) = result.written.and_then(|write| write.recapture(ui)) else {
            return false;
        };
        if written.phase != self.linux_phase() {
            return false;
        }
        self.accept_linux_revision(stamp, ui)
    }
    pub(super) fn accept_linux_revision(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
    ) -> bool {
        let Some(next) = self.stamp(stamp.surface, ui) else {
            return false;
        };
        if !self.matches_owner(stamp, ui)
            || self.linux.composing()
                && stamp.doc_revision.content.doc_rev != next.doc_revision.content.doc_rev
            || !self.linux.advance(stamp, next)
        {
            return false;
        }
        if self.linux.composing()
            && let Some(snapshot) = self.surrounding.as_mut().filter(|p| p.stamp == stamp)
        {
            snapshot.stamp = next;
        }
        true
    }
    pub(super) fn finish_linux_batch(
        &mut self,
        ui: Option<&mut HostedSurface>,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
    ) -> bool {
        let Some(stamp) = self.linux.finish_batch() else {
            return false;
        };
        let retry = self.linux_cancel_retry.take();
        let Some((ui, written)) = ui.and_then(|ui| {
            let written = match retry {
                Some(old) => old.recapture(ui)?,
                None => WrittenInput::current(ui)?,
            };
            (self.stamp(stamp.surface, ui) == Some(stamp)
                && written.phase == TextCompositionState::AwaitingCommit)
                .then_some((ui, written))
        }) else {
            self.linux.retire();
            self.surrounding = None;
            return true;
        };
        let result = stamp.with_text_input_target(ui, app, text, |_| {
            Some((
                TextInputRequest::CancelComposition {
                    expected: written.stamp,
                },
                (),
            ))
        });
        self.refresh_ime_owner(stamp.surface, ui);
        let current = WrittenInput::current(ui);
        if matches!(
            result,
            Some((TextInputOutcome::Applied | TextInputOutcome::Unchanged, ()))
        ) && self.matches_owner(stamp, ui)
            && current.is_some_and(|p| p.phase == TextCompositionState::Idle)
            && let Some(next) = self.stamp(stamp.surface, ui)
            && self.linux.confirm_batch_cancel(stamp, next)
        {
            self.confirm_keys.ending = None;
            builtin::finish_key_sequence(ui);
        } else if let Some(written) = written.recapture(ui)
            && self.stamp(stamp.surface, ui) == Some(stamp)
            && !matches!(result, Some((TextInputOutcome::Pending, ())))
        {
            if retry.is_none() {
                // Request one more event-loop turn. No later packet may claim this mark.
                self.linux_cancel_retry = Some(written);
                return true;
            }
            written.discard_mark(ui);
            app.sync_custom_ime(stamp.surface, ui, text);
            self.linux.retire();
        } else {
            self.linux.retire();
        }
        self.surrounding = None;
        true
    }
    pub(super) fn prepare_linux_delete(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut TextLayoutCache,
        before_bytes: usize,
        after_bytes: usize,
    ) -> Result<(ImeSessionStamp, Option<NativeInputResult>), Option<NativeInputResult>> {
        if self.linux_cancel_retry.is_some() {
            return Err(None);
        }
        let composing = self.linux.composing();
        let C::DeleteSurrounding { .. } = self
            .linux
            .handle(
                stamp,
                E::DeleteSurrounding {
                    before_bytes,
                    after_bytes,
                },
            )
            .ok_or(None)?
        else {
            return Err(None);
        };
        if !composing {
            return Ok((stamp, None));
        }
        let (_, expected) = stamp.resolve(ui).ok_or(None)?;
        let outcome = stamp
            .apply_request(
                ui,
                app,
                text,
                TextInputRequest::CancelComposition { expected },
            )
            .ok_or(None)?;
        let cancelled = Some(NativeInputResult::invalidate(outcome));
        if outcome == TextInputOutcome::Pending {
            return Err(cancelled);
        }
        self.refresh_ime_owner(stamp.surface, ui);
        let next = self.stamp(stamp.surface, ui).ok_or(cancelled)?;
        // Cancellation may advance composition generations. The committed
        // document must be unchanged, and the caller rechecks the excerpt.
        if !self.matches_owner(stamp, ui)
            || stamp.doc_revision.content.doc_rev != next.doc_revision.content.doc_rev
        {
            return Err(cancelled);
        }
        Ok((next, cancelled))
    }
}

#[test]
fn wayland_republishes_linked_commits_and_cancels_before_surrounding_delete() {
    use super::super::window_seam::tests::FakeWindow;
    let id = SurfaceId::ROOT;
    for primary in [0, 1] {
        let (mut ui, mut text, mut app, _) = super::ime_session_tests::linked_editor(primary);
        let platform = FakeWindow::default();
        let mut cache = ImeCache::default();
        let mapping = SurfaceCoordinates::new([240, 80], 1., 1.).mapping();
        cache.settle_linux(
            Some((id, &ui)),
            ImeTarget::current(id, &ui),
            ime_query_for(&ui, &mut text),
            mapping,
            &platform,
        );
        let initial = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        for event in [
            Ime::Preedit("拼".into(), None),
            Ime::Commit("值🚀".into()),
            Ime::Preedit("再".into(), None),
        ] {
            let stamp = cache.stamp(id, &ui).unwrap();
            let packet = cache.linux_input(stamp, event).unwrap();
            stamp
                .with_text_input_target(&mut ui, &mut app, &mut text, |p| {
                    Some((crate::text_surface::ime_request(p, &packet)?, ()))
                })
                .unwrap();
            cache.accept_linux_revision(stamp, &ui);
            cache.settle_linux(
                Some((id, &ui)),
                ImeTarget::current(id, &ui),
                ime_query_for(&ui, &mut text),
                mapping,
                &platform,
            );
            assert_eq!(
                cache.stamp(id, &ui).unwrap().ime_session_epoch,
                initial.ime_session_epoch
            );
        }
        assert_eq!(
            cache.linux.committed_surrounding(),
            Some(("值🚀|值🚀", [[7; 2], [15; 2]][primary]))
        );
        assert!(
            cache
                .delete_published_surrounding(id, &mut ui, &mut app, &mut text, 4, 0)
                .is_some_and(|result| result.shadow_valid)
        );
        assert!(!cache.linux.composing());
        assert!(app.0.active_preedit().is_none());
        assert!(cache.surrounding.is_none());
        cache.settle_linux(
            Some((id, &ui)),
            ImeTarget::current(id, &ui),
            ime_query_for(&ui, &mut text),
            mapping,
            &platform,
        );
        assert_eq!(
            cache.linux.committed_surrounding(),
            Some([("值|值🚀", [3; 2]), ("值🚀|值", [11; 2])][primary])
        );
        assert_eq!(
            cache.stamp(id, &ui).unwrap().ime_session_epoch,
            initial.ime_session_epoch
        );
    }
}

#[test]
fn cleared_mark_is_owned_only_until_commit_delete_or_batch_end() {
    use super::super::window_seam::tests::FakeWindow;
    use crate::session::HostApp;
    let id = SurfaceId::ROOT;
    for (wayland, delete, commit) in [
        (true, false, true),
        (true, false, false),
        (false, false, false),
        (true, true, true),
    ] {
        let (mut ui, mut text, mut app, _) = super::ime_session_tests::linked_editor(0);
        app.0 = fret_editor::EditorView::from_text("ab");
        app.0
            .attach_input(ui.custom_ime().unwrap().input_stamp().target);
        app.0.set_selection(fret_editor::SelectionSet::from_ranges(
            [fret_editor::SelectionRange::caret(1)],
            0,
            app.0.rope(),
        ));
        app.sync_custom_ime(id, &mut ui, &mut text);
        let platform = FakeWindow::default();
        let mut cache = ImeCache::default();
        let publish = |cache: &mut ImeCache, ui: &HostedSurface, text: &mut TextLayoutCache| {
            cache.settle_linux(
                Some((id, ui)),
                ImeTarget::current(id, ui),
                ime_query_for(ui, text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &platform,
            );
        };
        publish(&mut cache, &ui, &mut text);
        let initial = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        if !wayland {
            cache.linux.enable(initial, LinuxImeCapabilities::default());
        }
        for event in [
            Ime::Preedit("拼".into(), None),
            Ime::Preedit(String::new(), None),
        ] {
            let stamp = cache.stamp(id, &ui).unwrap();
            let packet = cache.linux_input(stamp, event).unwrap();
            stamp
                .apply_ime_input(&mut ui, &mut app, &mut text, &packet, &[])
                .unwrap();
            cache.accept_linux_revision(stamp, &ui);
        }
        assert_eq!(
            ui.custom_ime().unwrap().projection.composition_state(),
            fret_core::text::TextCompositionState::AwaitingCommit
        );
        if delete {
            let stamp = cache.stamp(id, &ui).unwrap();
            let mut result = cache
                .delete_published_surrounding(id, &mut ui, &mut app, &mut text, 1, 0)
                .unwrap();
            assert!(result.shadow_valid);
            result.capture(&ui);
            assert!(cache.confirm_linux_write(stamp, &ui, result));
        }
        if commit {
            let stamp = cache.stamp(id, &ui).unwrap();
            let packet = cache.linux_input(stamp, Ime::Commit("字".into())).unwrap();
            stamp
                .apply_ime_input(&mut ui, &mut app, &mut text, &packet, &[])
                .unwrap();
            cache.accept_linux_revision(stamp, &ui);
        }
        assert_eq!(
            cache.finish_linux_batch(Some(&mut ui), &mut app, &mut text),
            !commit
        );
        assert!(!ui.custom_ime().unwrap().is_composing());
        if !commit {
            let key = InputEvent::KeyDown {
                stroke: fret_core::KeyStroke::logical(
                    KeyCode::Character("q".into()),
                    Default::default(),
                ),
                repeat: false,
            };
            assert!(!ui.ime_owns_input(&key));
            app.0
                .type_text(app.0.input_status().stamp(), "q", 1)
                .unwrap();
            app.sync_custom_ime(id, &mut ui, &mut text);
        }
        publish(&mut cache, &ui, &mut text);
        let expected = if delete {
            "字b"
        } else if commit {
            "a字b"
        } else {
            "aqb"
        };
        assert_eq!(app.0.rope(), expected);
        assert_eq!(cache.linux.stamp(), cache.stamp(id, &ui));
        assert_eq!(
            cache.linux.committed_surrounding().map(|s| s.0),
            wayland.then_some(expected)
        );
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::super::super::window_seam::tests::FakeWindow;
    use super::*;
    use crate::session::HostApp;
    use fret_core::text::TextInputError;
    use fret_editor::{EditorView, SelectionSet};

    struct CancelTarget<A> {
        app: A,
        fail_once: bool,
        replace_suffix: bool,
    }
    impl<A: HostApp> HostApp for CancelTarget<A> {
        fn custom_text_input(
            &mut self,
            id: SurfaceId,
            ui: &mut HostedSurface,
            node: NodeId,
            request: TextInputRequest,
        ) -> Result<TextInputOutcome, TextInputError> {
            assert!(matches!(
                request,
                TextInputRequest::CancelComposition { .. }
            ));
            if std::mem::take(&mut self.fail_once) {
                return Err(TextInputError::Unavailable);
            }
            let outcome = self.app.custom_text_input(id, ui, node, request)?;
            if self.replace_suffix {
                let mut text = TextLayoutCache::new();
                assert!(text.register_font_bytes(ttf_noto_sans::REGULAR) > 0);
                self.app.sync_custom_ime(id, ui, &mut text);
                let stamp = ui.custom_ime().unwrap().input_stamp();
                self.app.custom_text_input(
                    id,
                    ui,
                    node,
                    TextInputRequest::ReplaceRange {
                        expected_target: stamp.target,
                        expected_content: stamp.content,
                        range_utf16: Utf16Range::new(4999, 5000),
                        text: "Z".into(),
                        selection_after_utf16: Some([1; 2]),
                    },
                )?;
            }
            Ok(outcome)
        }
        fn sync_custom_ime(
            &mut self,
            id: SurfaceId,
            ui: &mut HostedSurface,
            text: &mut TextLayoutCache,
        ) {
            self.app.sync_custom_ime(id, ui, text);
        }
    }

    #[test]
    fn post_write_selection_change_fences_commit_and_layout_cannot_adopt_it() {
        let id = SurfaceId::ROOT;
        let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
        let mut cache = ImeCache::default();
        let platform = FakeWindow::default();
        let publish = |cache: &mut ImeCache, ui: &HostedSurface, text: &mut TextLayoutCache| {
            cache.settle_linux(
                Some((id, ui)),
                ImeTarget::current(id, ui),
                ime_query_for(ui, text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &platform,
            );
        };
        publish(&mut cache, &ui, &mut text);
        let stamp = cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        let event = cache
            .linux_input(stamp, Ime::Preedit("n".into(), None))
            .unwrap();
        let mut result = NativeInputResult::from(
            stamp
                .apply_ime_input(&mut ui, &mut app, &mut text, &event, &[])
                .unwrap(),
        );
        result.capture(&ui);
        app.0.set_selection(SelectionSet::caret(2));
        app.sync_custom_ime(id, &mut ui, &mut text);
        assert!(!cache.confirm_linux_write(stamp, &ui, result));
        let next = cache.stamp(id, &ui).unwrap();
        publish(&mut cache, &ui, &mut text);
        assert!(cache.linux.stamp().is_none());
        assert!(
            cache
                .linux_input(next, Ime::Commit("late".into()))
                .is_none()
        );
        assert_eq!(app.0.rope(), "x|x");
    }

    #[test]
    fn gutter_dual_sync_and_resize_preserve_cancel_until_the_store_is_writable() {
        use super::super::ime_session_tests::{Gutter, linked_editor};
        use fret_editor::{SettlementMode, SharedEditorStore};
        let id = SurfaceId::ROOT;
        let (mut ui, mut text, mut app, _) = linked_editor(0);
        let store = SharedEditorStore::default();
        let doc = store
            .borrow_mut()
            .open_document("abc", SettlementMode::Standalone);
        let key = store.borrow_mut().open_view(doc).unwrap();
        let mut view = EditorView::from_store(store.clone(), key).unwrap();
        view.attach_input(app.0.input_status().stamp().target);
        view.add_gutter_column(Gutter);
        app.0 = view;
        app.sync_custom_ime(id, &mut ui, &mut text);
        let mut cache = ImeCache::default();
        cache.settle_linux(
            Some((id, &ui)),
            ImeTarget::current(id, &ui),
            ime_query_for(&ui, &mut text),
            SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
            &FakeWindow::default(),
        );
        cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
        for value in ["n", ""] {
            let stamp = cache.stamp(id, &ui).unwrap();
            let event = cache
                .linux_input(stamp, Ime::Preedit(value.into(), None))
                .unwrap();
            let mut result = NativeInputResult::from(
                stamp
                    .apply_ime_input(&mut ui, &mut app, &mut text, &event, &[])
                    .unwrap(),
            );
            result.capture(&ui);
            app.sync_custom_ime(id, &mut ui, &mut text);
            assert_ne!(
                result.written.unwrap().stamp.geometry,
                app.0.input_status().stamp().geometry
            );
            assert!(cache.confirm_linux_write(stamp, &ui, result));
        }
        let read = store.borrow();
        assert!(cache.finish_linux_batch(Some(&mut ui), &mut app, &mut text));
        let retry = cache.linux_cancel_retry.unwrap();
        app.0
            .prepare_frame(fret_render::Rect::new(0., 0., 360., 90.), &mut text);
        app.1.sync_ime(&mut ui, &mut app.0, (0., 0.));
        assert_ne!(retry.stamp.geometry, app.0.input_status().stamp().geometry);
        assert!(cache.finish_linux_batch(Some(&mut ui), &mut app, &mut text));
        assert!(app.0.has_composition());
        assert!(!cache.finish_linux_batch(Some(&mut ui), &mut app, &mut text));
        drop(read);
        app.sync_custom_ime(id, &mut ui, &mut text);
        assert!(!app.0.has_composition());
        assert_eq!(app.0.rope(), "abc");
    }

    #[test]
    fn batch_retry_and_same_length_external_change_preserve_ownership() {
        let id = SurfaceId::ROOT;
        for delete in [false, true] {
            let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
            let mut v = EditorView::from_text(&"a".repeat(5000));
            v.attach_input(app.0.input_status().stamp().target);
            v.set_selection(SelectionSet::caret(1));
            app.0 = v;
            app.sync_custom_ime(id, &mut ui, &mut text);
            let mut cache = ImeCache::default();
            let platform = FakeWindow::default();
            cache.settle_linux(
                Some((id, &ui)),
                ImeTarget::current(id, &ui),
                ime_query_for(&ui, &mut text),
                SurfaceCoordinates::new([240, 80], 1., 1.).mapping(),
                &platform,
            );
            cache.admit_event(id, &ui, &Ime::Enabled).unwrap();
            for packet in [
                Ime::Preedit("n".into(), None),
                Ime::Preedit(String::new(), None),
            ] {
                let stamp = cache.stamp(id, &ui).unwrap();
                let event = cache.linux_input(stamp, packet).unwrap();
                stamp
                    .apply_ime_input(&mut ui, &mut app, &mut text, &event, &[])
                    .unwrap();
                assert!(cache.accept_linux_revision(stamp, &ui));
            }
            let stamp = cache.stamp(id, &ui).unwrap();
            let mut target = CancelTarget {
                app,
                fail_once: !delete,
                replace_suffix: delete,
            };
            if delete {
                let result = cache
                    .delete_published_surrounding(id, &mut ui, &mut target, &mut text, 1, 0)
                    .unwrap();
                assert_eq!(result.outcome, TextInputOutcome::Applied);
                assert!(!result.shadow_valid);
                assert_eq!(target.app.0.rope().len_bytes(), 5000);
                assert_eq!(target.app.0.rope().byte_at(4999), Some(b'Z'));
            } else {
                assert!(cache.finish_linux_batch(Some(&mut ui), &mut target, &mut text));
                assert_eq!(cache.linux.awaiting_commit(), Some(stamp));
                assert!(cache.surrounding.is_some());
                assert!(
                    cache
                        .linux_input(stamp, Ime::Commit("late".into()))
                        .is_none()
                );
                assert!(cache.finish_linux_batch(Some(&mut ui), &mut target, &mut text));
                assert!(!cache.linux.composing());
                assert!(cache.surrounding.is_none());
                assert!(!target.app.0.has_composition());
                let expected = target.app.0.input_status().stamp();
                target.app.0.type_text(expected, "q", 0).unwrap();
                assert_eq!(target.app.0.rope().byte_at(1), Some(b'q'));
            }
        }
    }
}
