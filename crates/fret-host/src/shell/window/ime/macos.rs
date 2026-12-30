use super::*;
use crate::session::HostApp;
use fret_core::text::PreeditClause;
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_platform_macos::LogicalRect;
use fret_platform_macos::{InsertKind, MacOsImeEvent as E, MacOsShadowState};

#[derive(Clone, Copy)]
pub(super) struct Publication {
    token: [u64; 4],
    stamp: ImeSessionStamp,
    selection: [usize; 2],
    origin: usize,
    native_origin: usize,
}

#[derive(Default)]
enum AppKitAction {
    #[default]
    Edit,
    Unmark,
    Cancel,
}

#[derive(Default)]
pub(in crate::session) struct AppKitInput {
    replacement: Option<Utf16Range>,
    clauses: Vec<PreeditClause>,
    action: AppKitAction,
    insert: Option<InsertKind>,
    consumed_key: bool,
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn cache_visible_segments(
    shadow: &mut MacOsShadowState,
    snapshot: &crate::ImePublication,
    logical: impl Fn(fret_render::Rect) -> Option<LogicalRect>,
) {
    for segment in snapshot.segments().filter(|g| !g.clipped) {
        if let Some(rect) = logical(segment.rect) {
            shadow.cache_segment(segment.range.clone(), rect, segment.hits);
        }
    }
}

impl NativeWindow {
    #[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn settle_appkit(
        &mut self,
        ui: Option<&mut HostedSurface>,
        text: &mut TextLayoutCache,
    ) {
        let Some((surface, ui)) = self.active.zip(ui).filter(|_| !self.retiring) else {
            return;
        };
        if self.ime.appkit.is_some() && self.macos_ime.as_ref().is_some_and(|ime| !ime.is_enabled())
        {
            // Overflow can precede a redraw as well as an input drain.
            self.reject_queued_ime(self.ime.appkit.map(|p| p.stamp), ui);
            return;
        }
        let Some(target) = ImeTarget::current(surface, ui) else {
            return;
        };
        if self.ime.target.is_none() {
            // A replacement shadow cannot resume another session's pending commit.
            if target.owner.composing(ui) {
                return;
            }
            self.ime.target = Some(target);
            self.ime.occupant = ui.tree.occupant_id(target.owner.node);
            self.ime.handoff.enabled_for(Some(target));
            self.ime.accepts_phase(ImeWindowEvent::Enabled);
            target.owner.resume(ui);
        }
        let Some(stamp) = self.ime.stamp(surface, ui) else {
            return;
        };
        let mapping = self.input_mapping();
        let layout = desktop::DesktopLayout::new(mapping, self.pane_placement)
            .for_node(ui, target.owner.node);
        let logical = |r: fret_render::Rect| {
            let (r, _) = layout.bounds(r)?;
            let dpi = mapping.dpi() as f64;
            Some(LogicalRect {
                x: r.x as f64 / dpi,
                y: r.y as f64 / dpi,
                width: r.width as f64 / dpi,
                height: r.height as f64 / dpi,
            })
        };
        let ready = !self.occluded && ui.tree.has_settled_surface_layout(ui.root);
        let Some(snapshot) = stamp.prepared_publication(ui, text, &mut self.ime.builtin_frame)
        else {
            return;
        };
        let selection = snapshot.surrounding_selection_utf16();
        let origin = snapshot.projection.window_origin_utf16();
        let caret = (ready && !snapshot.is_clipped())
            .then(|| logical(snapshot.cursor_area()))
            .flatten();
        let geometry = snapshot.input_stamp().geometry;
        let publication = self.ime.appkit;
        let mut invalid = false;
        if let Some(platform) = &self.macos_ime {
            platform.sync(|s| {
                if publication.is_none_or(|p| {
                    p.stamp != stamp || p.selection != selection || p.origin != origin
                }) || s.stamp().is_none()
                {
                    let old = publication.map_or(origin, |p| p.native_origin);
                    self.ime.appkit = Publication::publish(s, stamp, snapshot, old);
                    if self.ime.appkit.is_none() {
                        invalid = true;
                        return;
                    }
                }
                s.set_geometry_stamp(Some([geometry.layout_gen, geometry.presentation_gen]));
                if s.has_events() {
                    s.set_caret(None);
                    return;
                }
                s.set_caret(caret);
                if ready {
                    cache_visible_segments(s, snapshot, logical);
                }
            });
        }
        if invalid {
            self.reject_queued_ime(self.ime.appkit.map(|p| p.stamp), ui);
        }
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn queue_appkit_mark(&self, text: &str) {
        self.macos_ime.as_ref().unwrap().sync(|store| {
            let end = text.encode_utf16().count();
            assert!(store.set_marked_text(text.into(), end..end, None, vec![]));
            assert!(store.has_events());
        });
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn reject_late_appkit_commit(&self) {
        self.macos_ime.as_ref().unwrap().sync(|store| {
            assert!(!store.insert_text("late".into(), None));
            assert!(!store.has_events());
        });
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn replay_shadow(&self, expected: &str, queue: bool) {
        self.macos_ime.as_ref().unwrap().sync(|store| {
            assert!(!store.has_events());
            assert_eq!(store.proposed_substring(0..usize::MAX).unwrap().1, expected);
            if queue {
                assert!(store.insert_text("X".into(), Some(1..1)));
                assert!(store.insert_text("Z".into(), Some(1..2)));
                assert!(store.has_events());
            }
        });
    }

    pub(in crate::session) fn next_appkit_input(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
    ) -> Option<(ImeSessionStamp, InputEvent, AppKitInput)> {
        if self.ime.appkit.is_some() && !self.macos_ime.as_ref()?.is_enabled() {
            self.reject_queued_ime(self.ime.appkit.map(|p| p.stamp), ui);
            return None;
        }
        let (token, event) = self.macos_ime.as_ref()?.pop_event()?;
        let Some(publication) = self.ime.appkit else {
            self.retire_native_queue();
            return None;
        };
        let current = self
            .active
            .filter(|&id| id == surface)
            .and_then(|id| self.ime.stamp(id, ui));
        let admitted = publication.admit(token, current);
        if let Some(stamp) = admitted
            && let Some(snapshot) = stamp.publication(ui)
        {
            if let Some((event, edit)) = publication.decode(event, &snapshot) {
                return Some((stamp, event, edit));
            }
            // An explicit range can also arrive in a later drain. Drop the
            // speculative splice without cancelling the clipped editor mark.
            if clipped_mark(&snapshot) {
                self.macos_ime.as_ref()?.sync(|s| {
                    self.ime.appkit =
                        Publication::publish(s, stamp, &snapshot, publication.native_origin);
                });
                if self.ime.appkit.is_some() {
                    return None;
                }
            }
        }
        self.reject_queued_ime(admitted, ui);
        None
    }

    pub(in crate::session) fn apply_appkit_input(
        &mut self,
        ui: &mut HostedSurface,
        (stamp, edit): (ImeSessionStamp, &AppKitInput),
        event: &InputEvent,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
    ) -> Option<NativeInputResult> {
        let time_ns = ui.tree.frame_monotonic_ns();
        let (outcome, marked) = stamp.with_text_input_target(ui, app, text, |p| {
            Some((edit.request(p, event, time_ns)?, p.is_composing()))
        })?;
        self.ime.refresh_ime_owner(stamp.surface, ui);
        finish_key_sequence(ui, edit.consumed_key);
        if let Some(target) = self.ime.target {
            let phase = match event {
                InputEvent::ImePreedit { text, .. } => ImeWindowEvent::preedit(text),
                _ => ImeWindowEvent::Commit,
            };
            self.ime.confirm_keys.observe_phase(
                target,
                phase,
                marked,
                Instant::now(),
                edit.consumed_key,
            );
        }
        let mut result = NativeInputResult::from(outcome);
        if matches!(edit.action, AppKitAction::Edit)
            && let InputEvent::ImePreedit { text, .. } = event
            && let Some(next) = self.ime.stamp(stamp.surface, ui)
            && let Some(snapshot) = next.publication(ui)
        {
            result.shadow_valid &= mark_matches(&snapshot, text.as_str());
        }
        Some(result)
    }

    pub(in crate::session) fn finish_appkit_input(
        &mut self,
        stamp: ImeSessionStamp,
        edit: &AppKitInput,
        ui: &mut HostedSurface,
        result: NativeInputResult,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
    ) -> bool {
        let current = result.written.and_then(|w| w.recapture(ui));
        if !result.shadow_valid
            && let Some(written) = current
        {
            // The editor rewrote this mark. Never cancel a mark installed by
            // on_actions, even on the same focused editor.
            written.discard_mark(ui);
            app.sync_custom_ime(stamp.surface, ui, text);
            self.ime.refresh_ime_owner(stamp.surface, ui);
        }
        let Some(next) = self.ime.stamp(stamp.surface, ui) else {
            return false;
        };
        let Some(p) = self.ime.appkit.as_mut() else {
            return false;
        };
        let Some(platform) = &self.macos_ime else {
            return false;
        };
        let Some(snapshot) = next.publication(ui) else {
            return false;
        };
        let unchanged = result.shadow_valid && current.is_some();
        let mut accepted = false;
        platform.sync(|s| {
            accepted = p.finish(s, next, edit, &snapshot, unchanged);
        });
        accepted
    }
}

impl AppKitInput {
    fn request(
        &self,
        snapshot: &ImePublication,
        event: &InputEvent,
        time_ns: u64,
    ) -> Option<TextInputRequest> {
        let expected = snapshot.input_stamp();
        match self.action {
            AppKitAction::Cancel => Some(TextInputRequest::CancelComposition { expected }),
            AppKitAction::Unmark => Some(TextInputRequest::UnmarkText { expected }),
            AppKitAction::Edit => {
                let request = desktop::request(snapshot, event, self.replacement, &self.clauses)?;
                Some(match request {
                    TextInputRequest::InsertText { expected, text }
                        if self.insert == Some(InsertKind::DirectTyping) =>
                    {
                        TextInputRequest::TypeText {
                            expected,
                            text,
                            time_ns,
                        }
                    }
                    request @ TextInputRequest::ReplaceRange { .. }
                        if self.insert == Some(InsertKind::ExplicitReplacement) =>
                    {
                        request
                    }
                    request @ TextInputRequest::CommitComposition { .. }
                        if self.insert == Some(InsertKind::CompositionCommit) =>
                    {
                        request
                    }
                    request if self.insert.is_none() => request,
                    _ => return None,
                })
            }
        }
    }
}

fn clipped_mark(snapshot: &ImePublication) -> bool {
    snapshot
        .projection
        .marked()
        .is_some_and(|m| m.clipped_start_byte().is_some())
}

impl Publication {
    fn admit(self, token: [u64; 4], current: Option<ImeSessionStamp>) -> Option<ImeSessionStamp> {
        current.filter(|stamp| token == self.token && *stamp == self.stamp)
    }

    fn decode(&self, event: E, snapshot: &ImePublication) -> Option<(InputEvent, AppKitInput)> {
        if snapshot.pending
            || self.origin != snapshot.projection.window_origin_utf16()
            || self.selection != snapshot.surrounding_selection_utf16()
        {
            return None;
        }
        let mut edit = AppKitInput::default();
        let (event, replacement, consumed) = match event {
            E::SetMarkedText {
                text,
                selected_range,
                replacement_range,
                clauses,
                consumed_key,
            } => {
                let selection = Utf16Range::new(selected_range.start, selected_range.end);
                edit.clauses =
                    desktop::clauses(clauses, text.encode_utf16().count(), Some(selection));
                (
                    InputEvent::ImePreedit {
                        text: text.into(),
                        selection_utf16: Some(selection),
                    },
                    replacement_range,
                    consumed_key,
                )
            }
            E::InsertText {
                text,
                replacement_range,
                kind,
                consumed_key,
            } => {
                edit.insert = Some(kind);
                (
                    InputEvent::TextCommit(text.into()),
                    replacement_range,
                    consumed_key,
                )
            }
            E::UnmarkText { consumed_key } => {
                edit.action = AppKitAction::Unmark;
                (
                    InputEvent::TextCommit(snapshot.projection.marked_text()?.into()),
                    None,
                    consumed_key,
                )
            }
            E::CancelComposition { consumed_key } => {
                edit.action = AppKitAction::Cancel;
                (
                    InputEvent::ImePreedit {
                        text: Default::default(),
                        selection_utf16: None,
                    },
                    None,
                    consumed_key,
                )
            }
        };
        edit.consumed_key = consumed;
        if let Some(r) = replacement {
            if clipped_mark(snapshot) {
                return None;
            }
            let local = |i| self.native_origin.checked_add(i)?.checked_sub(self.origin);
            edit.replacement = Some(Utf16Range::new(local(r.start)?, local(r.end)?));
        }
        Some((event, edit))
    }

    fn publish(
        shadow: &mut MacOsShadowState,
        stamp: ImeSessionStamp,
        snapshot: &ImePublication,
        old_origin: usize,
    ) -> Option<Self> {
        let selection = snapshot.surrounding_selection_utf16();
        let origin = snapshot.projection.window_origin_utf16();
        let token = stamp.token();
        let seam = snapshot
            .projection
            .marked()
            .map_or([false; 2], |m| [m.leading_cr(), m.trailing_lf()]);
        let explicit_empty = snapshot.projection.marked().is_some_and(|m| {
            let range = m.range();
            range.end - range.start == usize::from(m.leading_cr()) + usize::from(m.trailing_lf())
                && m.clipped_start_byte().is_none()
        });
        shadow
            .publish_authoritative(
                token,
                snapshot.surrounding_text(),
                selection,
                snapshot.marked_utf16(),
                [old_origin, origin],
                (explicit_empty, seam),
            )
            .then_some(Self {
                stamp,
                token,
                origin,
                native_origin: origin,
                selection,
            })
    }

    fn finish(
        &mut self,
        shadow: &mut MacOsShadowState,
        next: ImeSessionStamp,
        edit: &AppKitInput,
        snapshot: &ImePublication,
        unchanged: bool,
    ) -> bool {
        if !unchanged && snapshot.is_composing() {
            // Callbacks installed another mark. Retire the native context before
            // it can reuse its saved splice or deliver a late commit to that mark.
            shadow.abandon_composition();
            return false;
        }
        shadow.accept_popped_event();
        let mark = snapshot.projection.marked();
        let follows = match shadow.front_event() {
            // Only a full, untruncated implicit mark has a provable mapping
            // from the working window to an explicit replacement.
            Some(
                E::InsertText {
                    replacement_range: Some(r),
                    ..
                }
                | E::SetMarkedText {
                    replacement_range: Some(r),
                    ..
                },
            ) => {
                edit.replacement.is_none()
                    && !clipped_mark(snapshot)
                    && mark.is_some_and(|m| {
                        let range = m.range();
                        self.native_origin.checked_add(r.start) == Some(range.start)
                            && self.native_origin.checked_add(r.end) == Some(range.end)
                    })
            }
            Some(E::InsertText {
                kind: InsertKind::DirectTyping,
                ..
            }) => !snapshot.is_composing(),
            Some(E::SetMarkedText { .. }) => !snapshot.is_composing() || mark.is_some(),
            Some(
                E::InsertText {
                    kind: InsertKind::CompositionCommit,
                    ..
                }
                | E::UnmarkText { .. }
                | E::CancelComposition { .. },
            ) => mark.is_some(),
            _ => false,
        };
        if unchanged && !snapshot.pending && follows {
            self.stamp = next;
            self.selection = snapshot.surrounding_selection_utf16();
            self.origin = snapshot.projection.window_origin_utf16();
            return true;
        }
        let Some(p) = Self::publish(shadow, next, snapshot, self.native_origin) else {
            return false;
        };
        *self = p;
        true
    }
}

fn finish_key_sequence(ui: &mut HostedSurface, consumed_key: bool) {
    if consumed_key {
        builtin::finish_key_sequence(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::input::dispatch_surface_input_at;
    fn builtin_stamp(ui: &HostedSurface) -> ImeSessionStamp {
        let surface = SurfaceId::ROOT;
        let (target, doc_revision) = ImeTarget::resolve(surface, ui).unwrap();
        ImeSessionStamp {
            surface,
            occupant: ui.tree.occupant_id(target.owner.node).unwrap(),
            ime_session_epoch: 3,
            doc_revision,
        }
    }

    fn round_trip(
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
        queue: impl FnOnce(&mut MacOsShadowState),
    ) -> usize {
        let stamp = builtin_stamp(ui);
        let before = stamp.publication(ui).unwrap();
        let mut shadow = MacOsShadowState::default();
        let mut publication = Publication::publish(&mut shadow, stamp, &before, 0).unwrap();
        drop(before);
        queue(&mut shadow);
        drain(ui, app, text, &mut publication, &mut shadow)
    }

    fn drain(
        ui: &mut HostedSurface,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
        publication: &mut Publication,
        shadow: &mut MacOsShadowState,
    ) -> usize {
        let mut delivered = 0;
        while let Some((token, packet)) = shadow.pop_event() {
            assert_eq!(token, publication.token);
            let stamp = publication.stamp;
            let (event, edit) = publication
                .decode(packet, &stamp.publication(ui).unwrap())
                .unwrap();
            let (outcome, ()) = stamp
                .with_text_input_target(ui, app, text, |p| {
                    let request = edit.request(p, &event, 42)?;
                    if edit.insert == Some(InsertKind::ExplicitReplacement) {
                        assert!(matches!(request, TextInputRequest::ReplaceRange { .. }));
                    }
                    Some((request, ()))
                })
                .unwrap();
            assert_ne!(outcome, TextInputOutcome::Pending);
            let next = builtin_stamp(ui);
            let snapshot = next.publication(ui).unwrap();
            assert!(publication.finish(shadow, next, &edit, &snapshot, true));
            delivered += 1;
        }
        let after = publication.stamp.publication(ui).unwrap();
        assert_eq!(
            shadow.selection(),
            Some(after.surrounding_selection_utf16())
        );
        assert_eq!(
            shadow.proposed_substring(0..usize::MAX).unwrap().1,
            after.surrounding_text()
        );
        delivered
    }

    #[test]
    fn queued_appkit_edit_cannot_claim_an_updated_mark() {
        let (mut ui, _, [node, _]) = super::super::ime_session_tests::editors_with_text("");
        let surface = SurfaceId::ROOT;
        assert!(
            ui.tree
                .set_marked_text_utf16(ui.root, node, None, "A", [1; 2])
        );
        let target = ImeTarget::current(surface, &ui).unwrap();
        let mut cache = ImeCache {
            target: Some(target),
            occupant: ui.tree.occupant_id(node),
            ..Default::default()
        };
        cache.handoff.enabled_for(Some(target));
        assert!(cache.accepts_phase(ImeWindowEvent::Enabled));
        let stamp = cache.stamp(surface, &ui).unwrap();
        let publication = Publication {
            stamp,
            token: stamp.token(),
            selection: [1; 2],
            origin: 0,
            native_origin: 0,
        };
        let mut shadow = MacOsShadowState::default();
        assert!(shadow.publish(stamp.token(), "A", [1; 2]));
        assert!(shadow.insert_text("late".into(), Some(0..1)));
        assert_eq!(
            publication.admit(stamp.token(), cache.stamp(surface, &ui)),
            Some(stamp)
        );
        assert!(
            ui.tree
                .set_marked_text_utf16(ui.root, node, None, "B", [1; 2])
        );
        let (token, _) = shadow.pop_event().unwrap();
        assert!(cache.matches_owner(stamp, &ui));
        assert!(
            publication
                .admit(token, cache.stamp(surface, &ui))
                .is_none()
        );
        cache.retire(|_| {
            shadow.disable();
            true
        });
        assert!(!shadow.has_events());
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "B");
        assert!(ui.tree.text_commit_is_ime(node));
    }

    #[test]
    fn clamped_preedit_retires_only_its_own_mark_and_recovers() {
        let (mut ui, mut text, [node, _]) = super::super::ime_session_tests::editors_with_text("");
        ui.tree.set_text_input(
            node,
            Some(fret_core::text::TextEditConfig::default().with(|c| c.max_length = Some(1))),
        );
        let stamp = builtin_stamp(&ui);
        let event = InputEvent::ImePreedit {
            text: "ab".into(),
            selection_utf16: Some(Utf16Range::new(2, 2)),
        };
        let outcome = stamp
            .apply_ime_input(&mut ui, &mut (), &mut text, &event, &[])
            .unwrap();
        let mut result = NativeInputResult::from(outcome);
        result.capture(&ui);
        let next = builtin_stamp(&ui);
        assert!(!mark_matches(&next.publication(&ui).unwrap(), "ab"));
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "a");
        result.written.unwrap().discard_mark(&mut ui);
        assert!(!ui.tree.text_commit_is_ime(node));
        assert_eq!(
            round_trip(&mut ui, &mut (), &mut text, |s| assert!(
                s.insert_text("x".into(), None)
            )),
            1
        );
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "x");
        assert!(ui.tree.set_text_selection_utf16(node, [0, 1]));
        assert_eq!(
            round_trip(&mut ui, &mut (), &mut text, |s| {
                assert!(s.set_marked_text("n".into(), 1..1, None, vec![]));
                assert!(s.insert_text("你".into(), None));
            }),
            2
        );
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "你");
    }

    #[test]
    fn preedit_window_clipping_is_independent_of_caret_visibility() {
        let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
        let mut config = app.0.config().clone();
        config.projection.max_window_bytes = 4;
        app.0.set_config(config);
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        let stamp = builtin_stamp(&ui);
        let event = InputEvent::ImePreedit {
            text: "abcd1234".into(),
            selection_utf16: Some(Utf16Range::new(8, 8)),
        };
        stamp
            .apply_ime_input(&mut ui, &mut app, &mut text, &event, &[])
            .unwrap();
        let snapshot = ui.custom_ime().unwrap();
        assert_eq!(snapshot.projection.marked_text(), Some("1234"));
        assert!(mark_matches(snapshot, "abcd1234"));
        assert!(!mark_matches(snapshot, "1234abcd"));
        let mut full = snapshot.clone();
        full.projection = full
            .projection
            .with_marked(fret_core::text::MarkedRange::new(
                snapshot.projection.marked().unwrap().range(),
                vec![],
            ))
            .unwrap()
            .with_geometry(Default::default(), None, true);
        assert!(!mark_matches(&full, "abcd1234"));
    }

    #[test]
    fn rich_editor_dependent_explicit_range_is_dropped_and_implicit_finalizer_commits() {
        for explicit in [true, false] {
            let (mut ui, mut text, mut app) = super::super::ime_session_tests::rich_editor();
            let count = round_trip(&mut ui, &mut app, &mut text, |shadow| {
                assert!(shadow.set_marked_text("ni".into(), 2..2, Some(0..2), vec![]));
                assert!(shadow.insert_text("你".into(), explicit.then_some(0..2)));
            });
            assert_eq!(count, if explicit { 1 } else { 2 });
            assert_eq!(app.0.is_composing(), explicit);
            assert_eq!(
                app.0.state().editable_at(0).unwrap().text(),
                if explicit { "abtail" } else { "你tail" }
            );
        }
    }

    #[test]
    fn clipped_mark_never_projects_an_explicit_range_onto_adjacent_text() {
        for cursor in [0, 2] {
            let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
            let mut config = app.0.config().clone();
            config.projection.max_window_bytes = 4;
            app.0.set_config(config);
            app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            let count = round_trip(&mut ui, &mut app, &mut text, |s| {
                assert!(s.set_marked_text("你好".into(), cursor..cursor, None, vec![]));
                // A clipped projection must never alias the second native unit
                // to the adjacent committed separator.
                assert!(s.insert_text("Z".into(), Some(1..2)));
            });
            assert_eq!(count, 1);
            let p = ui.custom_ime().unwrap();
            assert_eq!(p.surrounding_text(), if cursor == 0 { "你" } else { "好|" });
            assert!(p.is_composing());
            assert_eq!(app.0.rope(), "x|x");
        }
    }

    #[test]
    fn rejected_explicit_edit_preserves_the_clipped_marks_undo_text_and_kind() {
        for (empty_mark, tail) in [(true, false), (false, false), (false, true)] {
            let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
            let mut config = app.0.config().clone();
            config.projection.max_window_bytes = 4;
            app.0.set_config(config);
            app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            let stamp = builtin_stamp(&ui);
            let mut shadow = MacOsShadowState::default();
            let mut p =
                Publication::publish(&mut shadow, stamp, ui.custom_ime().unwrap(), 0).unwrap();
            assert!(shadow.set_marked_text("你好".into(), 0..0, None, vec![]));
            assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
            assert_eq!(shadow.substring(0..1).as_deref(), Some("你"));
            if empty_mark {
                assert!(shadow.set_marked_text(String::new(), 0..0, Some(0..1), vec![]));
            } else {
                assert!(shadow.insert_text("x".into(), Some(0..1)));
            }
            if tail {
                assert!(shadow.insert_text("later".into(), None));
            }
            let (_, packet) = shadow.pop_event().unwrap();
            let live = ui.custom_ime().unwrap();
            assert!(p.decode(packet, live).is_none());
            p = Publication::publish(&mut shadow, p.stamp, live, p.native_origin).unwrap();
            assert!(!shadow.has_events());
            if empty_mark {
                assert!(shadow.unmark());
                assert!(matches!(shadow.front_event(), Some(E::UnmarkText { .. })));
            } else {
                assert!(shadow.cancel());
                // The shadow can undo only the contiguous excerpt. The editor
                // restores the adjacent separator on authoritative republication.
                assert_eq!(shadow.substring(0..1).as_deref(), Some("x"));
                assert!(shadow.substring(0..2).is_none());
                assert_eq!(shadow.selection(), Some([0, 1]));
            }
            assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
            assert_eq!(app.0.rope(), if empty_mark { "你好|你好" } else { "x|x" });
            if !empty_mark {
                assert_eq!(ui.custom_ime().unwrap().surrounding_text(), "x|x");
                assert_eq!(shadow.substring(0..2).as_deref(), Some("x|"));
            }
        }
    }

    #[test]
    fn dropped_empty_mark_in_the_same_batch_cannot_turn_unmark_into_cancel() {
        let (mut ui, mut text, [node, _]) = super::super::ime_session_tests::editors_with_text("x");
        let stamp = builtin_stamp(&ui);
        let mut shadow = MacOsShadowState::default();
        let mut p =
            Publication::publish(&mut shadow, stamp, &stamp.publication(&ui).unwrap(), 0).unwrap();
        assert!(shadow.set_marked_text("ab".into(), 2..2, Some(0..1), vec![]));
        assert!(shadow.set_marked_text(String::new(), 0..0, Some(0..2), vec![]));
        assert_eq!(drain(&mut ui, &mut (), &mut text, &mut p, &mut shadow), 1);
        assert!(shadow.unmark());
        assert!(matches!(shadow.front_event(), Some(E::UnmarkText { .. })));
        assert_eq!(drain(&mut ui, &mut (), &mut text, &mut p, &mut shadow), 1);
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "ab");
    }

    #[test]
    fn crlf_seam_preserves_committed_bytes_on_cancel_and_explicit_empty_unmark() {
        use fret_editor::{EditorView, SelectionRange, SelectionSet};
        // Leading CR and trailing LF seams must stay intact in shadow on cancel.
        for (source, caret, preedit, expected_mark) in
            [("a\rb", 2, "\n🌏", "\r\n🌏"), ("a\nb", 1, "🌏\r", "🌏\r\n")]
        {
            let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
            let target = app.0.input_status().stamp().target;
            app.0 = EditorView::from_text(source);
            app.0.attach_input(target);
            app.0
                .set_selection(SelectionSet::single(SelectionRange::caret(caret)));
            app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
            let stamp = builtin_stamp(&ui);
            let mut shadow = MacOsShadowState::default();
            let mut p =
                Publication::publish(&mut shadow, stamp, ui.custom_ime().unwrap(), 0).unwrap();
            let len_u16 = preedit.encode_utf16().count();
            assert!(shadow.set_marked_text(preedit.into(), len_u16..len_u16, None, vec![]));
            assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
            assert_eq!(
                ui.custom_ime().unwrap().projection.marked_text(),
                Some(expected_mark)
            );
            assert!(shadow.cancel());
            let source_u16 = source.encode_utf16().count();
            assert_eq!(shadow.substring(0..source_u16).as_deref(), Some(source));
            assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
            assert_eq!(app.0.rope(), source);
        }
        // Double-seamed explicit empty mark over `x` in "a\rx\nb" spans "\r\n"
        // visually, but remains explicit-empty so unmark() cancels and restores `x`.
        let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
        let target = app.0.input_status().stamp().target;
        app.0 = EditorView::from_text("a\rx\nb");
        app.0.attach_input(target);
        app.0
            .set_selection(SelectionSet::single(SelectionRange::caret(2)));
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        let stamp = builtin_stamp(&ui);
        let mut shadow = MacOsShadowState::default();
        let mut p = Publication::publish(&mut shadow, stamp, ui.custom_ime().unwrap(), 0).unwrap();
        assert!(shadow.set_marked_text(String::new(), 0..0, Some(2..3), vec![]));
        assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
        assert_eq!(
            ui.custom_ime().unwrap().projection.marked_text(),
            Some("\r\n")
        );
        assert!(shadow.unmark());
        assert!(matches!(
            shadow.front_event(),
            Some(E::CancelComposition { .. })
        ));
        assert_eq!(shadow.substring(0..5).as_deref(), Some("a\rx\nb"));
        assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
        assert_eq!(app.0.rope(), "a\rx\nb");
    }

    #[test]
    fn unmark_after_republication_commits_an_over_budget_grapheme() {
        let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
        let mut config = app.0.config().clone();
        config.projection.max_window_bytes = 4;
        app.0.set_config(config);
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        let stamp = builtin_stamp(&ui);
        let mut shadow = MacOsShadowState::default();
        let mut p = Publication::publish(&mut shadow, stamp, ui.custom_ime().unwrap(), 0).unwrap();
        let value = "👩‍💻";
        assert!(shadow.set_marked_text(value.into(), 0..0, None, vec![]));
        assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
        assert_eq!(shadow.marked_range(), Some(0..0));
        assert!(shadow.unmark());
        assert!(matches!(shadow.front_event(), Some(E::UnmarkText { .. })));
        assert_eq!(drain(&mut ui, &mut app, &mut text, &mut p, &mut shadow), 1);
        assert_eq!(app.0.rope(), "👩‍💻|👩‍💻");
        assert!(!ui.custom_ime().unwrap().is_composing());
    }

    #[test]
    fn implicit_new_mark_can_follow_typing_or_a_composition_commit() {
        for composing in [false, true] {
            let (mut ui, mut text, [node, _]) =
                super::super::ime_session_tests::editors_with_text("");
            let count = round_trip(&mut ui, &mut (), &mut text, |s| {
                if composing {
                    assert!(s.set_marked_text("ni".into(), 2..2, None, vec![]));
                }
                assert!(s.insert_text("你".into(), None));
                assert!(s.set_marked_text("h".into(), 1..1, None, vec![]));
            });
            assert_eq!(count, 2 + usize::from(composing));
            assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "你h");
            assert_eq!(
                ui.tree.marked_range_utf16(node),
                Some(Utf16Range::new(1, 2))
            );
        }
    }

    #[test]
    fn explicit_mark_accepts_an_implicit_finalizer_in_the_same_drain() {
        for unmark in [false, true] {
            let (mut ui, mut text, [node, _]) =
                super::super::ime_session_tests::editors_with_text("ab");
            let count = round_trip(&mut ui, &mut (), &mut text, |s| {
                assert!(s.set_marked_text("ni".into(), 2..2, Some(0..1), vec![]));
                assert!(if unmark {
                    s.unmark()
                } else {
                    s.insert_text("你".into(), None)
                });
            });
            assert_eq!(count, 2);
            assert_eq!(
                ui.tree.text_edit(node).unwrap().draft(),
                if unmark { "nib" } else { "你b" }
            );
            assert!(!ui.tree.text_commit_is_ime(node));
        }
    }

    #[test]
    fn replacing_a_delivered_mark_retires_its_native_context() {
        let (mut ui, mut text, [node, _]) =
            super::super::ime_session_tests::editors_with_text("ab");
        let stamp = builtin_stamp(&ui);
        let mut shadow = MacOsShadowState::default();
        let mut p =
            Publication::publish(&mut shadow, stamp, &stamp.publication(&ui).unwrap(), 0).unwrap();
        assert!(shadow.set_marked_text("A".into(), 1..1, Some(0..1), vec![]));
        let (_, packet) = shadow.pop_event().unwrap();
        let (event, edit) = p.decode(packet, &stamp.publication(&ui).unwrap()).unwrap();
        stamp
            .with_text_input_target(&mut ui, &mut (), &mut text, |s| {
                Some((edit.request(s, &event, 0)?, ()))
            })
            .unwrap();
        let written = WrittenInput::current(&ui).unwrap();
        assert!(
            ui.tree
                .set_marked_text_utf16(ui.root, node, None, "B", [1; 2])
        );
        let next = builtin_stamp(&ui);
        let live = next.publication(&ui).unwrap();
        assert!(written.recapture(&ui).is_none());
        assert!(!p.finish(&mut shadow, next, &edit, &live, false));
        assert!(shadow.stamp().is_none());
        assert!(!shadow.insert_text("late".into(), None));
        assert_eq!(live.projection.marked_text(), Some("B"));
    }

    #[test]
    fn default_bridge_tracks_single_to_multi_cursor_typing() {
        use fret_editor::{EditorView, SelectionRange, SelectionSet};
        let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
        let mut view = EditorView::from_text("|");
        view.attach_input(app.0.input_status().stamp().target);
        app.0 = view;
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        round_trip(&mut ui, &mut app, &mut text, |s| {
            assert!(s.insert_text("a".into(), None))
        });
        app.0.set_selection(SelectionSet::from_ranges(
            [SelectionRange::caret(1), SelectionRange::caret(2)],
            1,
            app.0.rope(),
        ));
        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
        assert_eq!(
            round_trip(&mut ui, &mut app, &mut text, |s| {
                assert!(s.insert_text("b".into(), None));
                assert!(s.insert_text("c".into(), None));
            }),
            2
        );
        assert_eq!(app.0.rope(), "abc|bc");
    }

    #[test]
    fn independent_typing_reacquires_each_parallel_selection() {
        use fret_editor::{EditorView, SelectionRange, SelectionSet};
        for linked in [false, true] {
            for primary in [0, 1] {
                for word in ["abc", "a字🚀"] {
                    let (mut ui, mut text, mut app, _) =
                        super::super::ime_session_tests::linked_editor(primary);
                    if !linked {
                        let mut v = EditorView::from_text("|");
                        v.attach_input(app.0.input_status().stamp().target);
                        v.set_selection(SelectionSet::from_ranges(
                            [SelectionRange::caret(0), SelectionRange::caret(1)],
                            primary,
                            v.rope(),
                        ));
                        app.0 = v;
                        app.sync_custom_ime(SurfaceId::ROOT, &mut ui, &mut text);
                    }
                    let count = round_trip(&mut ui, &mut app, &mut text, |s| {
                        for ch in word.chars() {
                            assert!(s.insert_text(ch.to_string(), None));
                        }
                    });
                    assert_eq!(count, word.chars().count());
                    assert_eq!(app.0.rope().to_string(), format!("{word}|{word}"));
                }
            }
        }
    }

    #[test]
    fn explicit_mark_replacement_and_implicit_empty_insert_agree_on_both_targets() {
        for replacement in [None, Some(""), Some("q")] {
            let queue = |s: &mut MacOsShadowState| {
                assert!(!s.insert_text(String::new(), None));
                assert!(!s.has_events());
                assert!(s.set_marked_text("ni".into(), 2..2, None, vec![]));
                assert!(s.insert_text(
                    replacement.unwrap_or_default().into(),
                    replacement.map(|_| 0..2)
                ));
            };
            let expected = match replacement {
                None => "x|x",
                Some("") => "|x",
                _ => "q|x",
            };
            let (mut ui, mut text, mut app, _) = super::super::ime_session_tests::linked_editor(0);
            assert_eq!(round_trip(&mut ui, &mut app, &mut text, queue), 2);
            assert_eq!(app.0.rope(), expected);
            let (mut ui, mut text, [node, _]) =
                super::super::ime_session_tests::editors_with_text("x|x");
            assert!(ui.tree.set_text_selection_utf16(node, [0, 1]));
            assert_eq!(round_trip(&mut ui, &mut (), &mut text, queue), 2);
            assert_eq!(
                builtin_stamp(&ui)
                    .publication(&ui)
                    .unwrap()
                    .surrounding_text(),
                expected
            );
        }
    }

    #[test]
    fn builtin_segments_resolve_both_halves_of_a_cell() {
        let (mut ui, mut text, [node, _]) =
            super::super::ime_session_tests::editors_with_text("abcdef");
        ui.tree
            .node_mut(node)
            .unwrap()
            .edit_style(|style| style.height = fret_core::layout::Length::Px(40.))
            .unwrap();
        ui.layout(
            SurfaceCoordinates::new([240, 80], 1., 1.).surface(),
            &mut text,
        )
        .unwrap();
        let stamp = builtin_stamp(&ui);
        let mut cache = None;
        let snapshot = stamp
            .prepared_publication(&mut ui, &mut text, &mut cache)
            .unwrap();
        let mut shadow = MacOsShadowState::default();
        assert!(shadow.publish(
            stamp.token(),
            snapshot.surrounding_text(),
            snapshot.surrounding_selection_utf16()
        ));
        cache_visible_segments(&mut shadow, snapshot, |r| {
            Some(LogicalRect {
                x: r.x.into(),
                y: r.y.into(),
                width: r.width.into(),
                height: r.height.into(),
            })
        });
        let (_, cell) = shadow.first_rect(2..3).unwrap();
        assert_eq!(
            [0.25, 0.75]
                .map(|f| shadow.index_at([cell.x + cell.width * f, cell.y + cell.height / 2.])),
            [Some(2), Some(3)]
        );
    }

    #[test]
    fn explicit_mark_restores_directed_selection_or_unmarks_visible_text() {
        for cancel in [true, false] {
            let (mut ui, mut text, [node, _]) =
                super::super::ime_session_tests::editors_with_text("abcd");
            assert!(ui.tree.set_text_selection_utf16(node, [4, 3]));
            let stamp = builtin_stamp(&ui);
            let mut publication = Publication {
                stamp,
                token: stamp.token(),
                selection: [4, 3],
                origin: 0,
                native_origin: 0,
            };
            let mut shadow = MacOsShadowState::default();
            assert!(shadow.publish(stamp.token(), "abcd", [4, 3]));
            assert!(shadow.set_marked_text("拼🚀".into(), 1..3, Some(0..2), vec![]));
            for marking in [true, false] {
                if !marking {
                    assert!(if cancel {
                        shadow.cancel()
                    } else {
                        shadow.unmark()
                    });
                }
                let (token, packet) = shadow.pop_event().unwrap();
                assert_eq!(token, publication.token);
                let stamp = publication.stamp;
                let (event, edit) = publication
                    .decode(packet, &stamp.publication(&ui).unwrap())
                    .unwrap();
                stamp
                    .with_text_input_target(&mut ui, &mut (), &mut text, |p| {
                        let request = edit.request(p, &event, 0)?;
                        if let InputEvent::TextCommit(value) = &event {
                            assert_eq!(value.as_str(), "拼🚀");
                            assert!(matches!(request, TextInputRequest::UnmarkText { .. }));
                        }
                        Some((request, ()))
                    })
                    .unwrap();
                let next = builtin_stamp(&ui);
                let snapshot = next.publication(&ui).unwrap();
                assert!(publication.finish(&mut shadow, next, &edit, &snapshot, true));
            }
            let live = publication.stamp.publication(&ui).unwrap();
            assert!(!live.is_composing());
            assert_eq!(
                (live.surrounding_text(), live.surrounding_selection_utf16()),
                if cancel {
                    ("abcd", [4, 3])
                } else {
                    ("拼🚀cd", [3, 3])
                }
            );
        }
    }

    #[test]
    fn selection_changes_in_actions_stop_even_independent_typing() {
        let (mut ui, mut text, [node, _]) = super::super::ime_session_tests::editors_with_text("");
        let stamp = builtin_stamp(&ui);
        let mut shadow = MacOsShadowState::default();
        let mut p =
            Publication::publish(&mut shadow, stamp, &stamp.publication(&ui).unwrap(), 0).unwrap();
        assert!(shadow.insert_text("a".into(), None));
        assert!(shadow.insert_text("b".into(), None));
        let (_, first) = shadow.pop_event().unwrap();
        let (event, edit) = p.decode(first, &stamp.publication(&ui).unwrap()).unwrap();
        stamp
            .with_text_input_target(&mut ui, &mut (), &mut text, |s| {
                Some((edit.request(s, &event, 0)?, ()))
            })
            .unwrap();
        let written = WrittenInput::current(&ui).unwrap();
        assert!(ui.tree.set_text_selection_utf16(node, [0; 2]));
        let next = builtin_stamp(&ui);
        let live = next.publication(&ui).unwrap();
        let unchanged = written.recapture(&ui).is_some();
        assert!(p.finish(&mut shadow, next, &edit, &live, unchanged));
        assert!(!shadow.has_events());
        assert_eq!(shadow.selection(), Some([0; 2]));
        assert_eq!(shadow.substring(0..1).as_deref(), Some("a"));
    }

    #[test]
    fn dependent_ranges_stop_after_typing_or_an_explicit_edit() {
        for explicit in [true, false] {
            let (mut ui, mut text, [node, _]) =
                super::super::ime_session_tests::editors_with_text("ab");
            assert!(ui.tree.set_text_selection_utf16(node, [1; 2]));
            let count = round_trip(&mut ui, &mut (), &mut text, |s| {
                assert!(s.insert_text("X".into(), explicit.then_some(1..1)));
                assert!(s.insert_text("Z".into(), Some(1..2)));
            });
            assert_eq!(count, 1);
            assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "aXb");
        }
    }

    #[test]
    fn linked_composition_publishes_the_live_editor_after_unmark_commit_or_cancel() {
        for primary in [0, 1] {
            for mode in 0..3 {
                let (mut ui, mut text, mut app, _) =
                    super::super::ime_session_tests::linked_editor(primary);
                let count = round_trip(&mut ui, &mut app, &mut text, |s| {
                    assert!(s.set_marked_text("值🚀".into(), 3..3, None, vec![]));
                    assert!(match mode {
                        0 => s.cancel(),
                        1 => s.unmark(),
                        _ => s.insert_text("字".into(), None),
                    });
                });
                assert_eq!(count, 2);
                assert_eq!(app.0.rope(), ["x|x", "值🚀|值🚀", "字|字"][mode]);
            }
        }
    }

    #[test]
    fn consumed_confirmation_releases_immediate_enter_and_escape() {
        let (mut ui, _, _) = super::super::ime_session_tests::editors_with_text("a");
        let now = Instant::now();
        for event in [
            InputEvent::ImePreedit {
                text: "ni".into(),
                selection_utf16: Some(Utf16Range::new(2, 2)),
            },
            InputEvent::TextCommit("你".into()),
        ] {
            assert!(
                dispatch_surface_input_at(
                    &mut ui,
                    &event,
                    fret_core::InputOrigin::Real,
                    None,
                    (None, None),
                    now,
                    |_| None
                )
                .consumed
            );
        }
        assert!(
            builtin_stamp(&ui)
                .publication(&ui)
                .unwrap()
                .surrounding_text()
                .contains('你')
        );
        finish_key_sequence(&mut ui, true);
        for key in [KeyCode::Escape, KeyCode::Enter] {
            let down = InputEvent::KeyDown {
                stroke: fret_core::KeyStroke::logical(key, Default::default()),
                repeat: false,
            };
            assert!(!ui.tree.ime_owns_input(ui.root, &down));
        }
    }
}

#[test]
fn clipped_segments_are_absent_from_appkit_rect_and_point_queries() {
    let (ui, _, _) = super::ime_session_tests::editors_with_text("");
    let mut snap = ImePublication::fixture(ui.root, Default::default(), 0, "ab", [0, 1]);
    let mut shadow = MacOsShadowState::default();
    assert!(shadow.publish([1; 4], "ab", [0, 1]));
    for i in 0..2 {
        snap.geometry.push(desktop::ImeSegment {
            stamp: Default::default(),
            range: i..i + 1,
            rect: fret_render::Rect::new(0., i as f32 * 20., 10., 15.),
            hits: [Some(i), Some(i + 1)],
            clipped: i == 0,
        });
    }
    cache_visible_segments(&mut shadow, &snap, |r| {
        Some(LogicalRect {
            x: 0.,
            y: r.y.into(),
            width: 10.,
            height: 15.,
        })
    });
    assert!(shadow.first_rect(0..1).is_none());
    assert_eq!(shadow.index_at([2., 4.]), None);
    assert!(shadow.first_rect(1..2).is_some());
    assert_eq!(shadow.index_at([2., 24.]), Some(1));
}

#[test]
fn synchronous_approval_reconciles_the_appkit_shadow() {
    let (mut ui, mut cache, mut app, node) = super::ime_session_tests::hosted_linked_editor();
    let surface = SurfaceId::ROOT;
    let stamp = ImeSessionStamp {
        surface,
        occupant: ui.tree.occupant_id(node).unwrap(),
        ime_session_epoch: 9,
        doc_revision: EditIdentity::custom(ui.custom_ime().unwrap().input_stamp()),
    };
    let mut publication = Publication {
        stamp,
        token: stamp.token(),
        selection: [0, 1],
        origin: 0,
        native_origin: 0,
    };
    let mut shadow = MacOsShadowState::default();
    assert!(shadow.publish(stamp.token(), "x|x", [0, 1]));
    assert!(shadow.set_marked_text("拼".into(), 1..1, None, vec![]));
    for marking in [true, false] {
        if !marking {
            assert!(shadow.insert_text("q".into(), None));
        }
        let (_, packet) = shadow.pop_event().unwrap();
        let (event, edit) = publication
            .decode(packet, ui.custom_ime().unwrap())
            .unwrap();
        publication
            .stamp
            .with_text_input_target(&mut ui, &mut app, &mut cache, |p| {
                Some((edit.request(p, &event, 0)?, ()))
            })
            .unwrap();
        let after = ui.custom_ime().unwrap();
        let next = ImeSessionStamp {
            doc_revision: EditIdentity::custom(after.input_stamp()),
            ..stamp
        };
        assert!(publication.finish(&mut shadow, next, &edit, after, true));
    }
    assert_eq!(shadow.substring(0..3).as_deref(), Some("q|q"));
}

#[test]
fn pending_direct_typing_cannot_authorize_the_next_appkit_replacement() {
    let (mut ui, mut text, mut app, node) = super::ime_session_tests::hosted_linked_editor();
    app.defer_settlement();
    let stamp = ImeSessionStamp {
        surface: SurfaceId::ROOT,
        occupant: ui.tree.occupant_id(node).unwrap(),
        ime_session_epoch: 1,
        doc_revision: EditIdentity::custom(ui.custom_ime().unwrap().input_stamp()),
    };
    let publication = Publication {
        stamp,
        token: stamp.token(),
        selection: [0, 1],
        origin: 0,
        native_origin: 0,
    };
    let mut shadow = MacOsShadowState::default();
    assert!(shadow.publish(stamp.token(), "x|x", [0, 1]));
    assert!(shadow.insert_text("q".into(), None));
    assert!(shadow.insert_text("z".into(), Some(0..1)));
    let (_, packet) = shadow.pop_event().unwrap();
    let (event, edit) = publication
        .decode(packet, ui.custom_ime().unwrap())
        .unwrap();
    let (outcome, ()) = stamp
        .with_text_input_target(&mut ui, &mut app, &mut text, |p| {
            let request = edit.request(p, &event, 42)?;
            assert!(matches!(
                request,
                TextInputRequest::TypeText { time_ns: 42, .. }
            ));
            Some((request, ()))
        })
        .unwrap();
    assert_eq!(outcome, TextInputOutcome::Pending);
    let live = ui.custom_ime().unwrap();
    assert!(live.pending);
    assert!(
        publication
            .decode(shadow.pop_event().unwrap().1, live)
            .is_none()
    );
    assert!(app.0.has_pending_host_proposals());
    assert_eq!(app.0.rope(), "x|x");
}
