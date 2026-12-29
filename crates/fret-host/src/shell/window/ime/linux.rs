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
                let Some(occupant) = ui.tree.occupant_id(target.node) else {
                    return false;
                };
                let Some(doc_revision) = target.revision(ui) else {
                    return false;
                };
                let stamp = ImeSessionStamp {
                    surface,
                    occupant,
                    ime_session_epoch: epoch,
                    doc_revision,
                };
                initial = SurroundingSnapshot::new(stamp, ui);
                if let Some(excerpt) = initial.as_ref().and_then(|s| s.update(ui)) {
                    return platform.ime_enable_with_surrounding(area, excerpt);
                }
            }
            platform.ime_update(update)
        });
        self.occupant = active.and_then(|(_, ui)| ui.tree.occupant_id(self.target?.node));
        let Some((surface, ui)) = active else { return };
        let Some(stamp) = self.stamp(surface, ui) else {
            return;
        };
        if let Some(previous) = self.linux.stamp() {
            if !previous.same_document(stamp) {
                self.retire(|update| platform.ime_update(update));
                return;
            }
            if previous != stamp && self.linux.composing() {
                // Only dispatch may advance an in-flight committed baseline.
                self.surrounding = None;
            }
            self.linux.advance(previous, stamp);
        } else {
            self.linux
                .enable(stamp, LinuxImeCapabilities::negotiate(wayland, false));
        }
        if self.linux.composing() || !self.linux.capabilities().surrounding_text() {
            return;
        }
        if initial.is_some() {
            self.surrounding = initial;
            if let Some(ImeUpdate::Surrounding {
                text,
                cursor,
                anchor,
            }) = self.surrounding.as_ref().and_then(|s| s.update(ui))
            {
                self.linux.publish(stamp, text, [anchor, cursor]);
            }
        } else {
            let mut sent = None;
            self.publish_surrounding(surface, ui, |update| {
                if let ImeUpdate::Surrounding {
                    text,
                    cursor,
                    anchor,
                } = &update
                {
                    sent = Some((text.clone(), [*anchor, *cursor]));
                }
                platform.ime_update(update)
            });
            if self.surrounding.is_some()
                && let Some((text, selection)) = sent
            {
                self.linux.publish(stamp, text, selection);
            }
        }
    }

    pub(super) fn linux_input(&mut self, stamp: ImeSessionStamp, event: Ime) -> Option<InputEvent> {
        let event = match event {
            Ime::Enabled => E::Enabled,
            Ime::Disabled => E::Disabled,
            Ime::Commit(t) => E::Commit(t),
            Ime::Preedit(t, s) => E::Preedit(t, s),
            _ => return None,
        };
        match self.linux.handle(stamp, event)? {
            C::Commit(text) => Some(InputEvent::TextCommit(text.into())),
            C::CancelComposition => Some(InputEvent::ImePreedit {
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
impl NativeWindow {
    pub(in crate::session) fn accept_linux_revision(
        &mut self,
        stamp: ImeSessionStamp,
        ui: &HostedSurface,
    ) {
        self.ime.accept_linux_revision(stamp, ui);
    }
    pub(in crate::session) fn reject_linux_delete(&mut self) {
        self.ime.linux.reject_delete();
    }
    pub(super) fn linux_delete(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        before_bytes: usize,
        after_bytes: usize,
    ) -> bool {
        self.ime
            .linux_delete(surface, ui, app, text, before_bytes, after_bytes)
    }
}
impl ImeCache {
    fn accept_linux_revision(&mut self, stamp: ImeSessionStamp, ui: &HostedSurface) {
        if let Some(next) = self.stamp(stamp.surface, ui)
            && stamp.same_document(next)
            && self.linux.advance(stamp, next)
            && self.linux.composing()
            && let Some(snapshot) = self.surrounding.as_mut().filter(|p| p.stamp == stamp)
        {
            snapshot.stamp = next;
        }
    }
    fn linux_delete(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
        app: &mut impl crate::session::HostApp,
        text: &mut fret_core::text::TextLayoutCache,
        before_bytes: usize,
        after_bytes: usize,
    ) -> bool {
        let Some(stamp) = self.stamp(surface, ui) else {
            return false;
        };
        let composing = self.linux.composing();
        let committed = self
            .linux
            .committed_surrounding()
            .map(|(text, _)| text.to_owned());
        if !self.handoff.is_active()
            || self.surrounding.as_ref().is_none_or(|s| s.stamp != stamp)
            || !matches!(
                self.linux.handle(
                    stamp,
                    E::DeleteSurrounding {
                        before_bytes,
                        after_bytes
                    }
                ),
                Some(C::DeleteSurrounding { .. })
            )
        {
            return false;
        }
        if !composing {
            return true;
        }
        let node = stamp.occupant.node;
        if let SessionDocRevision::Custom(_, Some(expected)) = stamp.doc_revision {
            if !app.custom_text_input(
                surface,
                ui,
                node,
                fret_core::text::TextInputRequest::CancelComposition { expected },
            ) {
                return false;
            }
            app.sync_custom_ime(surface, ui, text);
        } else {
            let _ = ui.tree.discard_text_preedit(ui.root, node);
        }
        let Some(target) = ImeTarget::current(surface, ui) else {
            return false;
        };
        if self.target.is_none_or(|old| {
            old != ImeTarget {
                epoch: old.epoch,
                ..target
            }
        }) {
            return false;
        }
        self.target = Some(target);
        self.handoff.refresh_owner(Some(target));
        let Some(next) = self.stamp(surface, ui) else {
            return false;
        };
        let Some(restored) = SurroundingSnapshot::new(next, ui) else {
            return false;
        };
        let draft = ui
            .tree
            .text_edit(node)
            .map(|e| e.draft())
            .or_else(|| ui.custom_ime().map(|s| s.surrounding_text()));
        if !stamp.same_document(next)
            || draft.and_then(|d| d.get(restored.excerpt.clone())) != committed.as_deref()
        {
            return false;
        }
        let Some(baseline) = &mut self.surrounding else {
            return false;
        };
        baseline.stamp = next;
        self.linux.advance(stamp, next) && *baseline == restored
    }
}

#[test]
fn wayland_republishes_linked_commits_and_cancels_before_surrounding_delete() {
    use super::super::window_seam::tests::FakeWindow;
    use crate::session::HostApp;
    let id = SurfaceId::ROOT;
    for primary in [0, 1] {
        let (mut ui, mut text, mut app, node) = super::ime_session_tests::linked_editor(primary);
        let platform = FakeWindow::default();
        let mut cache = ImeCache::default();
        let mapping = SurfaceCoordinates::new([240, 80], 1., 1.).mapping();
        cache.settle_target(
            Some((id, &ui)),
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
            let req = crate::text_surface::ime_request(ui.custom_ime().unwrap(), &packet).unwrap();
            assert!(app.custom_text_input(id, &mut ui, node, req));
            app.sync_custom_ime(id, &mut ui, &mut text);
            cache.accept_linux_revision(stamp, &ui);
            cache.settle_target(
                Some((id, &ui)),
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
        assert!(cache.linux_delete(id, &mut ui, &mut app, &mut text, 4, 0));
        assert!(!cache.linux.composing());
        assert!(app.0.active_preedit().is_none());
        assert!(cache.surrounding.as_ref().unwrap().contains_delete(4, 0));
        let owner = cache.stamp(id, &ui).unwrap();
        let expected = ui.custom_ime().unwrap().input_stamp().unwrap();
        assert!(app.custom_text_input(
            id,
            &mut ui,
            node,
            fret_core::text::TextInputRequest::DeleteSurrounding {
                expected_target: expected.target,
                expected_content: expected.content,
                expected_composition: expected.composition,
                before_bytes: 4,
                after_bytes: 0,
            }
        ));
        app.sync_custom_ime(id, &mut ui, &mut text);
        cache.accept_linux_revision(owner, &ui);
        cache.settle_target(
            Some((id, &ui)),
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
