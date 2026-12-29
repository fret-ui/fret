use super::{
    desktop::{clauses, custom_request, draft_and_selection},
    *,
};
use crate::session::{HostApp, input::dispatch_surface_input_at};
use fret_core::{
    InputResponse,
    text::{PreeditClause, TextInputRequest, TextLayoutCache},
};
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
use fret_platform_macos::LogicalRect;
use fret_platform_macos::{InsertKind, MacOsImeEvent as E};

#[derive(Clone, Copy)]
pub(super) struct Publication {
    token: [u64; 4],
    stamp: ImeSessionStamp,
    selection: [usize; 2],
    origin: usize,
    native_origin: usize,
    before_mark: Option<[usize; 2]>,
}

#[derive(Default)]
pub(in crate::session) struct AppKitInput {
    replacement: Option<Utf16Range>,
    clauses: Vec<PreeditClause>,
    unmark: bool,
    pub(in crate::session) direct: bool,
    consumed_key: bool,
    commit: Option<desktop::ExpectedCommit>,
    marking: bool,
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
fn cache_visible_segments(
    shadow: &mut fret_platform_macos::MacOsShadowState,
    snapshot: &crate::CustomImeSnapshot,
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
        let Some(target) = ImeTarget::current(surface, ui) else {
            return;
        };
        if self.ime.target.is_none() {
            self.ime.target = Some(target);
            self.ime.occupant = ui.tree.occupant_id(target.node);
            self.ime.handoff.enabled_for(Some(target));
            self.ime.accepts_phase(ImeWindowEvent::Enabled);
            if !target.custom {
                ui.tree.resume_text_ime(ui.root, target.node);
            }
        }
        let Some(stamp) = self.ime.stamp(surface, ui) else {
            return;
        };
        let Some((draft, selection)) = draft_and_selection(ui, target.node) else {
            return;
        };
        let origin = ui
            .custom_ime()
            .filter(|s| s.node() == target.node)
            .map_or(0, |s| s.origin_utf16);
        let mapping = self.input_mapping();
        let layout =
            desktop::DesktopLayout::new(mapping, self.pane_placement).for_node(ui, target.node);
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
        let caret = desktop::caret_query(ui, text)
            .filter(|q| !q.clipped && ready)
            .and_then(|q| logical(q.cursor_area));
        let geometry = ui
            .custom_ime()
            .and_then(|s| s.input_stamp())
            .map(|s| [s.geometry.layout_gen, s.geometry.presentation_gen]);
        let publication = self.ime.appkit;
        let mut invalid = false;
        if let Some(platform) = &self.macos_ime {
            platform.sync(|s| {
                if publication.is_none_or(|p| {
                    p.stamp != stamp || p.selection != selection || p.origin != origin
                }) || s.stamp().is_none()
                {
                    let refreshed = publication
                        .is_some_and(|p| p.origin == origin && p.selection == selection)
                        && !s.has_events()
                        && s.acknowledge(stamp.token(), draft, selection).is_some();
                    if !refreshed && !s.publish(stamp.token(), draft, selection) {
                        invalid = true;
                        return;
                    }
                    self.ime.appkit = Some(Publication {
                        token: stamp.token(),
                        stamp,
                        selection,
                        origin,
                        native_origin: origin,
                        before_mark: publication.and_then(|p| p.before_mark),
                    });
                }
                s.set_geometry_stamp(geometry);
                if s.has_edits() {
                    s.set_caret(None);
                    return;
                }
                s.set_caret(caret);
                if !ready {
                    return;
                }
                if let Some(snap) = ui.custom_ime().filter(|c| c.node() == target.node) {
                    cache_visible_segments(s, snap, logical);
                } else {
                    for r in [
                        ui.tree.selected_range_utf16(target.node),
                        ui.tree.marked_range_utf16(target.node),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if r.start != r.end
                            && let Some(rect) = ui
                                .tree
                                .bounds_for_range_utf16(target.node, r, text)
                                .and_then(logical)
                        {
                            s.cache_rect(r.start..r.end, rect);
                        }
                    }
                }
            });
        }
        if invalid {
            self.retire_ime_session(Some(ui));
        }
    }

    #[cfg(all(test, feature = "backend-cpu"))]
    pub(in crate::session) fn replay_shadow(&self, expected: &str, queue: bool) {
        self.macos_ime.as_ref().unwrap().sync(|store| {
            assert!(!store.has_events());
            assert_eq!(store.proposed_substring(0..usize::MAX).unwrap().1, expected);
            if queue {
                assert!(store.insert_text("X".into(), Some(1..1)));
                assert!(store.insert_text("Z".into(), Some(1..2)));
                assert!(store.has_edits());
            }
        });
    }

    pub(in crate::session) fn next_appkit_input(
        &mut self,
        surface: SurfaceId,
        ui: &mut HostedSurface,
    ) -> Option<(ImeSessionStamp, InputEvent, AppKitInput)> {
        if self.ime.appkit.is_some() && !self.macos_ime.as_ref()?.is_enabled() {
            self.retire_ime_session(Some(ui));
            return None;
        }
        loop {
            let (token, event) = self.macos_ime.as_ref()?.pop_event()?;
            if matches!(
                event,
                E::KeyDownFallback(_) | E::KeyUpFallback(_) | E::DoCommandBySelector(_)
            ) {
                continue;
            }
            let publication = self.ime.appkit?;
            let stamp = publication.stamp;
            let node = stamp.occupant.node;
            if token != publication.token
                || surface != stamp.surface
                || ui
                    .custom_ime()
                    .filter(|s| s.node() == node)
                    .map_or(0, |s| s.origin_utf16)
                    != publication.origin
                || !self.matches_ime_session(stamp, ui)
                || draft_and_selection(ui, node).is_none_or(|(_, s)| s != publication.selection)
            {
                self.retire_ime_session(Some(ui));
                return None;
            }
            let local = |r: Range<usize>| {
                let offset = |i| {
                    publication
                        .native_origin
                        .checked_add(i)?
                        .checked_sub(publication.origin)
                };
                Some(Utf16Range::new(offset(r.start)?, offset(r.end)?))
            };
            let mut edit = AppKitInput::default();
            let event = match event {
                E::SetMarkedText {
                    text,
                    selected_range,
                    replacement_range,
                    clauses: runs,
                    consumed_key,
                } => {
                    edit.consumed_key = consumed_key;
                    edit.marking = true;
                    if let Some(r) = replacement_range {
                        let Some(r) = local(r) else {
                            self.retire_ime_session(Some(ui));
                            return None;
                        };
                        edit.replacement = Some(r);
                    }
                    let selection = Utf16Range::new(selected_range.start, selected_range.end);
                    edit.clauses = clauses(runs, text.encode_utf16().count(), Some(selection));
                    InputEvent::ImePreedit {
                        text: text.into(),
                        selection_utf16: Some(selection),
                    }
                }
                E::InsertText {
                    text,
                    replacement_range,
                    kind,
                    consumed_key,
                } => {
                    edit.consumed_key = consumed_key;
                    edit.direct = kind == InsertKind::DirectTyping;

                    if let Some(r) = replacement_range {
                        let Some(r) = local(r) else {
                            self.retire_ime_session(Some(ui));
                            return None;
                        };
                        edit.replacement = Some(r);
                    }
                    InputEvent::TextCommit(text.into())
                }
                E::UnmarkText { consumed_key } => {
                    edit.consumed_key = consumed_key;
                    edit.unmark = true;
                    let value = ui
                        .tree
                        .marked_range_utf16(node)
                        .and_then(|r| ui.tree.text_for_range_utf16(node, r))
                        .unwrap_or_default();
                    InputEvent::TextCommit(value.into())
                }
                E::CancelComposition { consumed_key } => {
                    edit.consumed_key = consumed_key;
                    InputEvent::ImePreedit {
                        text: Default::default(),
                        selection_utf16: None,
                    }
                }
                _ => continue,
            };
            if let InputEvent::TextCommit(value) = &event
                && let Some(s) = ui.custom_ime().filter(|s| {
                    s.node() == node
                        && (s.expects_receipt
                            || s.last_receipt.is_some()
                            || s.linked_targets
                            || edit.direct && s.multi_cursor)
                })
            {
                let unmarked;
                let text = if edit.unmark {
                    let units: Vec<_> = s.surrounding_text().encode_utf16().collect();
                    unmarked = String::from_utf16(units.get(s.marked_utf16.clone()?)?).ok()?;
                    unmarked.as_str()
                } else {
                    value.as_str()
                };
                edit.commit = Some(desktop::ExpectedCommit::capture(
                    s,
                    text,
                    edit.replacement,
                    edit.direct,
                )?);
            }
            return Some((stamp, event, edit));
        }
    }

    pub(in crate::session) fn apply_appkit_input(
        &mut self,
        ui: &mut HostedSurface,
        (stamp, edit): (ImeSessionStamp, &AppKitInput),
        event: &InputEvent,
        now: Instant,
        app: &mut impl HostApp,
        text: &mut TextLayoutCache,
    ) -> InputResponse {
        let node = stamp.occupant.node;
        let rejected = || InputResponse::default().with(|r| r.suppressed = true);
        let accepted = || {
            InputResponse::default().with(|r| {
                r.consumed = true;
                r.target = Some(node);
            })
        };
        if !self.matches_ime_session(stamp, ui) {
            return rejected();
        }
        if let Some(p) = &mut self.ime.appkit
            && matches!(event,InputEvent::ImePreedit{text,..} if !text.is_empty())
        {
            p.before_mark.get_or_insert(p.selection);
        }
        let response = if let SessionDocRevision::Custom(_, Some(expected)) = stamp.doc_revision {
            let request = if edit.unmark {
                Some(TextInputRequest::UnmarkText {
                    expected: ui
                        .custom_ime()
                        .and_then(|c| c.input_stamp())
                        .unwrap_or(expected),
                })
            } else {
                custom_request(ui, stamp, event, edit.replacement, &edit.clauses)
            };
            if !request.is_some_and(|req| app.custom_text_input(stamp.surface, ui, node, req)) {
                return rejected();
            }
            app.sync_custom_ime(stamp.surface, ui, text);
            accepted()
        } else if let (Some(range), InputEvent::TextCommit(value)) = (edit.replacement, event) {
            let revision = ui.tree.text_edit(node).map(|e| e.content_revision());
            if !ui.tree.replace_text_in_range_utf16(
                ui.root,
                node,
                range,
                value,
                ChangeSource::Keyboard,
            ) {
                return rejected();
            }
            ui.notify_text_change(node, revision, ChangeSource::Keyboard);
            accepted()
        } else if matches!(event,InputEvent::ImePreedit{text,..} if text.is_empty())
            && ui.tree.text_edit(node).is_some()
        {
            let _ = ui.tree.discard_text_preedit(ui.root, node);
            if let Some(selection) = self.ime.appkit.and_then(|p| p.before_mark)
                && draft_and_selection(ui, node).is_some_and(|(_, current)| current != selection)
            {
                let _ = ui.tree.set_text_selection_utf16(node, selection);
            }
            accepted()
        } else {
            if let Some(r) = edit.replacement
                && ui.tree.marked_range_utf16(node) != Some(r)
                && !ui.tree.set_text_selection_utf16(node, [r.start, r.end])
            {
                return rejected();
            }
            dispatch_surface_input_at(
                ui,
                event,
                fret_core::InputOrigin::Real,
                None,
                (None, None),
                now,
                |_| None,
            )
        };
        if response.consumed && !response.suppressed {
            ui.record_native_preedit(stamp, &edit.clauses);
            if let (Some(previous), Some(current)) =
                (self.ime.target, ImeTarget::current(stamp.surface, ui))
                && (ImeTarget {
                    epoch: previous.epoch,
                    ..current
                }) == previous
            {
                self.ime.target = Some(current);
                self.ime.handoff.refresh_owner(Some(current));
            }
            self.request_redraw();
        }
        response
    }

    pub(in crate::session) fn finish_appkit_input(
        &mut self,
        stamp: ImeSessionStamp,
        edit: &AppKitInput,
        ui: &mut HostedSurface,
    ) -> bool {
        if !self.matches_ime_owner(stamp, ui) {
            return false;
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
        let mut accepted = false;
        platform.sync(|s| {
            accepted = p.settle(s, next, edit, ui);
            if !accepted {
                // Drop all dependent ranges before AppKit may re-enter on invalidation.
                s.disable();
            }
        });
        finish_key_sequence(ui, accepted && edit.consumed_key);
        accepted
    }
}

impl Publication {
    fn settle(
        &mut self,
        s: &mut fret_platform_macos::MacOsShadowState,
        next: ImeSessionStamp,
        edit: &AppKitInput,
        ui: &HostedSurface,
    ) -> bool {
        let node = next.occupant.node;
        let Some((draft, selection)) = draft_and_selection(ui, node) else {
            return false;
        };
        let custom = ui.custom_ime().filter(|s| s.node() == node);
        let origin = custom.map_or(0, |s| s.origin_utf16);
        let mark = custom.map_or_else(
            || ui.tree.marked_range_utf16(node).map(|r| r.start..r.end),
            |s| s.marked_utf16.clone(),
        );
        let Some(r) = s.receipt() else { return false };
        let units: Vec<_> = draft.encode_utf16().collect();
        let expected = desktop::Window {
            origin: self.native_origin,
            text: r.units(),
            selection: r.selection(),
            mark: r.mark(),
        };
        let actual = desktop::Window {
            origin,
            text: &units,
            selection,
            mark: mark.clone(),
        };
        // Parallel typing can also splice text before the primary cursor.
        // Only the primary insertion is predicted by AppKit. Never carry a
        // dependent native range across a non-identical projection.
        let parallel = edit.commit.as_ref().is_some_and(|c| c.parallel);
        if let Some(commit) = &edit.commit
            && (parallel && s.has_edits() || !custom.is_some_and(|c| commit.verify(c)))
        {
            return false;
        }
        if (!parallel && !expected.agrees(&actual))
            || (custom.is_none() && units.len() != r.units().len())
        {
            return false;
        }
        let Some(token) = s.reconcile(
            next.token(),
            draft,
            selection,
            mark,
            [self.native_origin, origin],
        ) else {
            return false;
        };
        if !edit.marking {
            self.before_mark = None;
        }
        self.token = token;
        self.stamp = next;
        self.selection = selection;
        self.origin = origin;
        if !s.has_edits() {
            self.native_origin = origin;
        }
        true
    }
}

fn finish_key_sequence(ui: &mut HostedSurface, consumed_key: bool) {
    if consumed_key {
        ui.tree.finish_ime_key_sequence(ui.root);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verify_each_appkit_receipt_against_the_live_editor_before_the_next_splice() {
        use fret_platform_macos::MacOsShadowState;
        for value in ["", "XX", "Y", "X"] {
            let (mut ui, _, [node, _]) = super::super::ime_session_tests::editors_with_text("ab");
            assert!(ui.tree.set_text_selection_utf16(node, [1; 2]));
            let stamp = ImeSessionStamp {
                surface: SurfaceId::ROOT,
                occupant: ui.tree.occupant_id(node).unwrap(),
                ime_session_epoch: 3,
                doc_revision: SessionDocRevision::Core(
                    ui.tree.text_edit(node).unwrap().doc_revision(),
                ),
            };
            let mut publication = Publication {
                stamp,
                token: stamp.token(),
                selection: [1; 2],
                origin: 0,
                native_origin: 0,
                before_mark: None,
            };
            let mut s = MacOsShadowState::default();
            assert!(s.publish(stamp.token(), "ab", [1; 2]));
            assert!(s.insert_text("X".into(), None));
            assert!(s.insert_text("Z".into(), Some(1..2)));
            s.pop_event().unwrap();
            if !value.is_empty() {
                assert!(ui.tree.replace_text_in_range_utf16(
                    ui.root,
                    node,
                    Utf16Range::new(1, 1),
                    value,
                    ChangeSource::Keyboard
                ));
            }
            let next = ImeSessionStamp {
                doc_revision: SessionDocRevision::Core(
                    ui.tree.text_edit(node).unwrap().doc_revision(),
                ),
                ..stamp
            };
            assert_eq!(
                publication.settle(&mut s, next, &AppKitInput::default(), &ui),
                value == "X"
            );
            assert_eq!(publication.stamp, if value == "X" { next } else { stamp });
            assert_eq!(publication.token, stamp.token());
        }
    }

    #[test]
    fn consumed_confirmation_releases_immediate_enter_and_escape() {
        let (mut ui, _, [node, _]) = super::super::ime_session_tests::editors_with_text("a");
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
        assert!(ui.tree.text_edit(node).unwrap().draft().contains('你'));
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
fn linked_appkit_receipts_republish_the_live_window_on_commit_unmark_and_cancel() {
    use fret_platform_macos::MacOsShadowState;
    for second in [false, true] {
        for mode in 0..5 {
            let (mut ui, _, _) = super::ime_session_tests::editors_with_text("");
            let node = ui.root;
            let stamp = ImeSessionStamp {
                surface: SurfaceId::ROOT,
                occupant: ui.tree.occupant_id(node).unwrap(),
                ime_session_epoch: 9,
                doc_revision: SessionDocRevision::Custom(1, None),
            };
            let a = if second { 2 } else { 0 };
            let sel = [a, a + 1];
            let mut p = Publication {
                stamp,
                token: stamp.token(),
                selection: sel,
                origin: 10,
                native_origin: 10,
                before_mark: None,
            };
            let mut shadow = MacOsShadowState::default();
            assert!(shadow.publish(stamp.token(), "x|x", sel));
            let snapshot = |rev, text: &str, anchor, cursor, origin, mark: Option<Range<usize>>| {
                let mut s = crate::CustomImeSnapshot::new(node, rev, 1, Default::default())
                    .with_surrounding(text, anchor, cursor)
                    .with_composition(mark.is_some(), None);
                s.origin_utf16 = origin;
                s.linked_targets = mode != 4;
                s.marked_utf16 = mark;
                s
            };
            assert!(shadow.set_marked_text("值🚀".into(), 3..3, None, vec![]));
            shadow.pop_event().unwrap();
            ui.set_custom_ime(Some(snapshot(
                1,
                if second { "x|值🚀" } else { "值🚀|x" },
                a + 7,
                a + 7,
                10,
                Some(a..a + 3),
            )));
            assert!(p.settle(
                &mut shadow,
                stamp,
                &AppKitInput {
                    marking: true,
                    ..Default::default()
                },
                &ui
            ));
            let mut edit = AppKitInput::default();
            let (value, origin, rev) = match mode {
                0 => {
                    assert!(shadow.cancel());
                    ("x|x", 10, 1)
                }
                1 => {
                    assert!(shadow.unmark());
                    edit.unmark = true;

                    ("值🚀|值🚀", 14, 2)
                }
                2 => {
                    assert!(shadow.insert_text(String::new(), None));

                    ("|", 14, 2)
                }
                _ => {
                    assert!(shadow.insert_text("字🚀".into(), None));

                    ("字🚀|字🚀", 14, 2)
                }
            };
            let caret = if second {
                value.len()
            } else {
                value.find('|').unwrap()
            };
            let mut live = snapshot(
                rev,
                value,
                if mode == 0 { a } else { caret },
                caret,
                origin,
                None,
            );
            if mode != 0 {
                let mut source = fret_core::TextInputStamp::default();
                source.content.doc_rev = 1;
                let range = Utf16Range::new(10 + a, 11 + a);
                let mut before = ui.custom_ime().unwrap().clone();
                before.stamp = Some(source);
                before.committed_target = Some(range);
                let text = value.split('|').next().unwrap();
                edit.commit = desktop::ExpectedCommit::capture(&before, text, None, false);
                let mut result = source;
                result.content.doc_rev = rev;
                live.stamp = Some(result);
                if mode != 4 {
                    live.last_receipt = Some(fret_core::text::TextInputCommitReceipt::new(
                        source,
                        rev,
                        range,
                        text.into(),
                        live.surrounding_selection_utf16().map(|i| i + origin),
                        if second {
                            text.encode_utf16().count() as isize - 1
                        } else {
                            0
                        },
                        true,
                    ));
                }
            }
            ui.set_custom_ime(Some(live));
            shadow.pop_event().unwrap();
            let next = ImeSessionStamp {
                doc_revision: SessionDocRevision::Custom(rev, None),
                ..stamp
            };
            assert_eq!(p.settle(&mut shadow, next, &edit, &ui), mode != 4);
            if mode != 4 {
                assert_eq!(p.native_origin, origin);
                assert_eq!(shadow.stamp(), Some(next.token()));
                assert_eq!(
                    shadow.substring(0..value.encode_utf16().count()).as_deref(),
                    Some(value)
                );
                assert_eq!(
                    shadow.selection(),
                    Some(ui.custom_ime().unwrap().surrounding_selection_utf16())
                );
            }
        }
    }
}

#[test]
fn clipped_segments_are_absent_from_appkit_rect_and_point_queries() {
    let (ui, _, _) = super::ime_session_tests::editors_with_text("");
    let mut snap = crate::CustomImeSnapshot::new(ui.root, 1, 1, Default::default());
    snap.stamp = Some(Default::default());
    let mut shadow = fret_platform_macos::MacOsShadowState::default();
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
        doc_revision: SessionDocRevision::Custom(1, ui.custom_ime().unwrap().stamp),
    };
    let mut publication = Publication {
        stamp,
        token: stamp.token(),
        selection: [0, 1],
        origin: 0,
        native_origin: 0,
        before_mark: None,
    };
    let mut shadow = fret_platform_macos::MacOsShadowState::default();
    assert!(shadow.publish(stamp.token(), "x|x", [0, 1]));
    assert!(shadow.set_marked_text("拼".into(), 1..1, None, vec![]));
    for marking in [true, false] {
        let before = ui.custom_ime().unwrap();
        let mut edit = AppKitInput {
            marking,
            ..Default::default()
        };
        let event = if marking {
            InputEvent::ImePreedit {
                text: "拼".into(),
                selection_utf16: None,
            }
        } else {
            assert!(shadow.insert_text("q".into(), None));
            edit.commit = desktop::ExpectedCommit::capture(before, "q", None, false);
            InputEvent::TextCommit("q".into())
        };
        shadow.pop_event().unwrap();
        let request = crate::text_surface::ime_request(before, &event).unwrap();
        assert!(app.custom_text_input(surface, &mut ui, node, request));
        app.sync_custom_ime(surface, &mut ui, &mut cache);
        let after = ui.custom_ime().unwrap();
        let next = ImeSessionStamp {
            doc_revision: SessionDocRevision::Custom(after.doc_revision(), after.stamp),
            ..stamp
        };
        assert!(publication.settle(&mut shadow, next, &edit, &ui));
    }
    assert_eq!(shadow.substring(0..3).as_deref(), Some("q|q"));
}
