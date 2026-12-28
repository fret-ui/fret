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
        if let Some(next) = self.ime.stamp(stamp.surface, ui)
            && stamp.same_document(next)
            && self.ime.linux.advance(stamp, next)
            && self.ime.linux.composing()
            && let Some(snapshot) = self.ime.surrounding.as_mut().filter(|p| p.stamp == stamp)
        {
            snapshot.stamp = next;
        }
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
        let Some(stamp) = self.ime.stamp(surface, ui) else {
            return false;
        };
        let composing = self.ime.linux.composing();
        let committed = self
            .ime
            .linux
            .committed_surrounding()
            .map(|(text, _)| text.to_owned());
        if !self.ime.handoff.is_active()
            || self
                .ime
                .surrounding
                .as_ref()
                .is_none_or(|s| s.stamp != stamp)
            || !matches!(
                self.ime.linux.handle(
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
        if self.ime.target.is_none_or(|old| {
            old != ImeTarget {
                epoch: old.epoch,
                ..target
            }
        }) {
            return false;
        }
        self.ime.target = Some(target);
        self.ime.handoff.refresh_owner(Some(target));
        let Some(next) = self.ime.stamp(surface, ui) else {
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
        let Some(baseline) = &mut self.ime.surrounding else {
            return false;
        };
        baseline.stamp = next;
        self.ime.linux.advance(stamp, next) && *baseline == restored
    }
}
