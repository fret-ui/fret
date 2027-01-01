//! A borrow of a retained editor for one native publication or input dispatch.
use super::{
    HostedSurface, ImePurpose, ImeTarget, InputEvent, NativePreedit, NodeId, SeatId, SurfaceId,
    Utf16Range,
};
use fret_core::{
    ChangeSource, InputResponse, InputRoutingVerdict,
    text::{PreparedTextGeometry, TextLayoutCache, target::*},
};

pub(super) fn finish_key_sequence(ui: &mut HostedSurface) {
    ui.tree.finish_ime_key_sequence(ui.root);
}

pub(super) fn resume(ui: &mut HostedSurface, node: NodeId) {
    ui.tree.resume_text_ime(ui.root, node);
}

pub(super) fn discard(ui: &mut HostedSurface, node: NodeId, epoch: u64) {
    if ui.tree.text_ime_epoch(node) == Some(epoch) {
        let _ = ui.tree.discard_text_preedit(ui.root, node);
    }
}

pub(super) fn status(ui: &HostedSurface, node: NodeId) -> Option<TextInputStatus> {
    let tree = &ui.tree;
    let edit = tree.text_edit(node)?;
    let rights = tree.text_capabilities(ui.root, SeatId::PRIMARY, node);
    let protected = !rights.can_export()
        || tree.secret_text(node)
        || edit
            .config()
            .is_some_and(|c| c.ime_purpose == ImePurpose::Password);
    let stamp = TextInputStamp::new(
        TextTargetStamp::new(
            edit.editor_incarnation(),
            edit.session_incarnation(),
            tree.seat_stamp(SeatId::PRIMARY),
        ),
        TextContentStamp::new(edit.editor_incarnation(), edit.committed_revision(), 0)
            .with_window_revision(edit.composition_generation()),
        TextCompositionStamp::new(edit.doc_revision().0, edit.composition_generation()),
        tree.text_geometry_stamp(node),
    );
    Some(TextInputStatus::new(stamp, protected, !rights.can_edit()))
}

pub(super) fn committed_window(ui: &HostedSurface, node: NodeId) -> Option<(&str, [usize; 2])> {
    let edit = ui.tree.text_edit(node)?;
    Some((edit.draft(), edit.selection_bytes()))
}

pub(super) fn projection(
    ui: &HostedSurface,
    node: NodeId,
    geometry: Option<&PreparedTextGeometry>,
) -> TextInputProjection {
    let status = status(ui, node).expect("live editor");
    let tree = &ui.tree;
    let query = geometry.and_then(|g| g.ime_query(tree));
    let caret = query.as_ref().map(|q| q.cursor_area()).unwrap_or_default();
    if status.is_protected() {
        return TextInputProjection::Protected(ProtectedTextInputProjection::new(
            status.stamp(),
            caret,
            ProtectedTextPurpose::Password,
        ));
    }
    let edit = tree.text_edit(node).expect("exclusive editor borrow");
    let mut p = PublicTextInputProjection::new(
        status.stamp(),
        edit.draft().into(),
        0,
        edit.selection_bytes(),
        edit.draft().len(),
    )
    .expect("retained selection is in the draft")
    .with_document_coverage(true)
    .with_capabilities(
        edit.config().is_some_and(|c| c.multiline),
        status.is_readonly(),
    )
    .with_geometry(caret, None, query.is_some_and(|q| q.clipped()));
    if let Some(target) = edit.composition_target_utf16() {
        p = p.with_committed_target(target);
        if let Some(mark) = tree.marked_range_utf16(node) {
            let clauses = ui.native_preedit_clauses(node);
            let bounds = geometry
                .and_then(|g| g.bounds_for_range(tree, mark).ok())
                .map(|b| b.rect());
            let clipped = p.clipped();
            p = p.with_geometry(caret, bounds, clipped);
            p = p
                .with_marked(MarkedRange::new(mark, clauses.to_vec()))
                .expect("clauses were validated against this retained mark");
        } else {
            p = p.awaiting_commit();
        }
    }
    TextInputProjection::Public(p)
}

/// A focused retained editor. Shaping is confined to preparation, never to a query.
pub struct BuiltinTextTarget<'a> {
    ui: &'a mut HostedSurface,
    node: NodeId,
    geometry: Option<PreparedTextGeometry>,
}
impl std::fmt::Debug for BuiltinTextTarget<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuiltinTextTarget")
            .field("node", &self.node)
            .field("status", &self.input_status())
            .finish_non_exhaustive()
    }
}
impl HostedSurface {
    /// Native clause decorations relative to the current UiTree marked range.
    /// Custom text targets receive their clauses directly in SetMarkedText.
    pub fn native_preedit_clauses(&self, node: NodeId) -> &[fret_core::text::PreeditClause] {
        let Some(mark) = &self.native_preedit else {
            return &[];
        };
        if mark.occupant.node() == node
            && mark.occupant.is_live_in(&self.tree)
            && self.tree.text_ime_epoch(node) == Some(mark.epoch)
            && self
                .tree
                .text_edit(node)
                .is_some_and(|e| e.doc_revision() == mark.revision)
            && self.tree.marked_range_utf16(node).is_some()
            && ImeTarget::current(SurfaceId::ROOT, self)
                .is_some_and(|t| t.owner.node == node && !t.owner.is_custom())
        {
            &mark.clauses
        } else {
            &[]
        }
    }
    fn record_editor_clauses(&mut self, node: NodeId, clauses: &[fret_core::text::PreeditClause]) {
        self.native_preedit = None;
        if !clauses.is_empty()
            && let Some(range) = self.tree.marked_range_utf16(node)
            && let Some(mark) = self.tree.text_for_range_utf16(node, range)
            && fret_core::text::PreeditClause::validate_all(mark, clauses).is_ok()
            && let Some(edit) = self.tree.text_edit(node)
            && let Some(epoch) = self.tree.text_ime_epoch(node)
        {
            let Some(occupant) = self.tree.occupant_id(node) else {
                return;
            };
            self.native_preedit = Some(NativePreedit {
                occupant,
                revision: edit.doc_revision(),
                epoch,
                clauses: clauses.to_vec(),
            });
        }
    }

    /// Borrow the focused builtin editor with geometry from the last settled layout.
    pub fn builtin_text_target(
        &mut self,
        cache: &mut TextLayoutCache,
    ) -> Option<BuiltinTextTarget<'_>> {
        let node = self.tree.ime_target_for_seat(self.root, SeatId::PRIMARY)?;
        let geometry = (!status(self, node)?.is_protected()
            && self.tree.has_settled_surface_layout(self.root))
        .then(|| cache.prepare_text_geometry(&self.tree, self.root, node))
        .flatten();
        Some(BuiltinTextTarget {
            ui: self,
            node,
            geometry,
        })
    }
}
impl<'a> BuiltinTextTarget<'a> {
    /// A mutation never needs to shape the editor it is about to invalidate.
    pub(super) fn for_input(ui: &'a mut HostedSurface, node: NodeId) -> Option<Self> {
        (ui.tree.ime_target_for_seat(ui.root, SeatId::PRIMARY) == Some(node)).then_some(Self {
            ui,
            node,
            geometry: None,
        })
    }

    fn public(&self) -> Result<(), TextInputError> {
        if self.input_status().is_protected() {
            Err(TextInputError::Protected)
        } else {
            Ok(())
        }
    }
    fn geometry(&self) -> Result<&PreparedTextGeometry, TextInputError> {
        self.public()?;
        self.geometry.as_ref().ok_or(TextInputError::PendingLayout)
    }
    fn dispatch(&mut self, event: InputEvent) -> bool {
        let ui = &mut *self.ui;
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            Default::default(),
        );
        response.consumed && !response.suppressed
    }
    fn replace(&mut self, range: Utf16Range, value: &str, selection: Option<[usize; 2]>) -> bool {
        let node = self.node;
        self.native_edit(value, |ui| match selection {
            Some(after) => ui
                .tree
                .replace_and_select_ime_utf16(ui.root, node, range, value, after),
            None => ui.tree.replace_text_in_range_utf16(
                ui.root,
                node,
                range,
                value,
                ChangeSource::Keyboard,
            ),
        })
    }
    fn native_edit(&mut self, value: &str, apply: impl FnOnce(&mut HostedSurface) -> bool) -> bool {
        let ui = &mut *self.ui;
        // Capture ownership before Core consumes the mark and changes the edit channel.
        let event = InputEvent::TextCommit(value.into());
        let snapshot = ui.controls.capture_ime_input(&ui.tree, &event);
        let applied = apply(ui);
        if applied {
            let mut response = InputResponse::default().with(|r| {
                r.consumed = true;
                r.target = Some(self.node);
                r.verdict = InputRoutingVerdict::ControlDefault;
            });
            ui.controls.route_input(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                &event,
                snapshot,
                &mut response,
            );
        }
        applied
    }
}
impl TextInputTarget for BuiltinTextTarget<'_> {
    fn has_composition(&self) -> bool {
        self.ui.tree.text_commit_is_ime(self.node)
    }
    fn retire_surface(&mut self) {
        let _ = self.ui.tree.discard_text_preedit(self.ui.root, self.node);
        self.ui.native_preedit = None;
    }
    fn input_status(&self) -> TextInputStatus {
        status(self.ui, self.node).expect("exclusive editor borrow")
    }
    fn input_projection(&self) -> TextInputProjection {
        projection(self.ui, self.node, self.geometry.as_ref())
    }
    fn text_for_range(&self, range: Utf16Range) -> Result<TextInputWindowSlice, TextInputError> {
        self.public()?;
        let text = self
            .ui
            .tree
            .text_for_range_utf16(self.node, range)
            .ok_or(TextInputError::InvalidBoundary)?;
        Ok(TextInputWindowSlice::new(text.into(), range))
    }
    fn bounds_for_range(&self, range: Utf16Range) -> Result<TextRangeBounds, TextInputError> {
        self.geometry()?.bounds_for_range(&self.ui.tree, range)
    }
    fn union_bounds_for_range(&self, range: Utf16Range) -> Result<TextRangeBounds, TextInputError> {
        self.geometry()?
            .union_bounds_for_range(&self.ui.tree, range)
    }
    fn position_at_point(&self, point: [f32; 2]) -> Result<TextHitPosition, TextInputError> {
        self.geometry()?.position_at_point(&self.ui.tree, point)
    }
    fn apply_input(
        &mut self,
        request: TextInputRequest,
    ) -> Result<TextInputOutcome, TextInputError> {
        use TextInputRequest::*;
        let status = self.input_status();
        let node = self.node;
        if status.is_readonly() {
            return Err(TextInputError::ReadOnly);
        }
        if status.is_protected()
            && !matches!(
                request,
                TypeText { .. } | InsertText { .. } | CancelComposition { .. }
            )
        {
            return Err(TextInputError::Protected);
        }
        let composing = self.has_composition();
        let Some(request) = request.resolve_for_input(status.stamp(), composing)? else {
            return Ok(TextInputOutcome::Unchanged);
        };
        let applied = match request {
            TypeText { text, time_ns, .. } => {
                self.ui.tree.sample_frame_time(time_ns);
                self.dispatch(InputEvent::TextCommit(text.as_str().into()))
            }
            InsertText { text, .. } | CommitComposition { text, .. } => {
                self.dispatch(InputEvent::TextCommit(text.as_str().into()))
            }
            ReplaceRange {
                range_utf16,
                text,
                selection_after_utf16,
                ..
            } => self.replace(range_utf16, text.as_str(), selection_after_utf16),
            SetSelection {
                selection_utf16, ..
            } => self.ui.tree.set_text_selection_utf16(node, selection_utf16),
            SetMarkedText {
                replace_range_utf16,
                text,
                relative_selection_utf16,
                mut clauses,
                ..
            } => {
                let text = text.as_str();
                if self
                    .ui
                    .tree
                    .text_edit(node)
                    .and_then(|e| e.config())
                    .is_some_and(|c| c.multiline)
                {
                    PreeditClause::validate_all(text, &clauses)?;
                } else {
                    PreeditClause::normalize_single_line(text, &mut clauses)?;
                }
                let ok = self.ui.tree.set_marked_text_utf16(
                    self.ui.root,
                    node,
                    replace_range_utf16,
                    text,
                    relative_selection_utf16,
                );
                if ok {
                    self.ui.record_editor_clauses(node, &clauses);
                }
                ok
            }
            ClearMarkedText { .. } => {
                if self.ui.tree.marked_range_utf16(node).is_none() {
                    return Ok(TextInputOutcome::Unchanged);
                }
                self.dispatch(InputEvent::ImePreedit {
                    text: Default::default(),
                    selection_utf16: None,
                })
            }
            CancelComposition { .. } => {
                if !composing {
                    return Ok(TextInputOutcome::Unchanged);
                }
                self.ui.tree.discard_text_preedit(self.ui.root, node)
            }
            UnmarkText { .. } => {
                let range = self
                    .ui
                    .tree
                    .marked_range_utf16(node)
                    .ok_or(TextInputError::StaleComposition)?;
                if range.start == range.end {
                    return self.apply_input(CancelComposition {
                        expected: status.stamp(),
                    });
                }
                let value = self.text_for_range(range)?;
                self.dispatch(InputEvent::TextCommit(value.text().into()))
            }
            DeleteSurrounding {
                before_bytes,
                after_bytes,
                ..
            } => {
                if before_bytes == 0 && after_bytes == 0 {
                    return Ok(TextInputOutcome::Unchanged);
                }
                self.native_edit("", |ui| {
                    ui.tree
                        .delete_surrounding_ime(ui.root, node, before_bytes, after_bytes)
                })
            }
            _ => return Err(TextInputError::Rejected),
        };
        if !applied {
            return Err(TextInputError::Rejected);
        }
        Ok(if self.input_status().stamp() == status.stamp() {
            TextInputOutcome::Unchanged
        } else {
            TextInputOutcome::Applied
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::ime_session_tests::editors_with_text;
    use super::*;
    use TextInputRequest::*;
    use fret_core::{
        ChangeReason, KeyCode, KeyStroke, UiAction, UiTree,
        text::{TextDecorationStyle, TextEditConfig},
    };
    fn public(t: &dyn TextInputTarget) -> PublicTextInputProjection {
        let TextInputProjection::Public(p) = t.input_projection() else {
            panic!("expected public input")
        };
        p
    }
    fn mark(t: &mut dyn TextInputTarget, r: Option<Utf16Range>) {
        let s = t.input_status().stamp();
        let clause = PreeditClause::new(
            Utf16Range::new(0, 1),
            PreeditClauseStyle::Converted,
            TextDecorationStyle::Solid,
        );
        t.apply_input(SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: r,
            text: "ni".into(),
            relative_selection_utf16: [2, 0],
            clauses: vec![clause],
        })
        .unwrap();
        let p = public(t);
        assert_eq!(p.composition_state(), TextCompositionState::Marked);
        assert_eq!(p.marked().unwrap().clauses(), [clause]);
        assert_eq!(p.stamp().content.doc_rev, s.content.doc_rev);
        assert_ne!(p.stamp().content.window_rev, s.content.window_rev);
    }
    #[test]
    fn surrounding_delete_never_filters_committed_selection() {
        use fret_core::text::{BeforeInputPolicy as Policy, FilterMode, InputCharset};
        for backward in [false, true] {
            for policy in [
                Policy::charset(InputCharset::AsciiDigits, FilterMode::Strip),
                Policy::charset(InputCharset::AsciiDigits, FilterMode::Reject),
                Policy::max_scalars(1, FilterMode::Strip),
                Policy::max_scalars(1, FilterMode::Reject),
            ] {
                let (mut ui, mut cache, [node, _]) = editors_with_text("1a23");
                let original = if backward { [3, 1] } else { [1, 3] };
                assert!(ui.tree.set_text_selection_utf16(node, original));
                assert!(ui.tree.set_text_before_input(node, Some(policy)));
                let mut t = ui.builtin_text_target(&mut cache).unwrap();
                let s = t.input_status().stamp();
                t.apply_input(DeleteSurrounding {
                    expected_target: s.target,
                    expected_content: s.content,
                    expected_composition: s.composition,
                    before_bytes: 1,
                    after_bytes: 1,
                })
                .unwrap();
                let p = public(&t);
                assert_eq!(p.text(), "a2");
                assert_eq!(p.selection_utf16(), if backward { [2, 0] } else { [0, 2] });
                let undo = KeyStroke::logical(
                    KeyCode::Character("z".into()),
                    t.ui.tree.shortcut_platform().primary_modifiers(),
                );
                assert!(t.dispatch(InputEvent::KeyDown {
                    stroke: undo,
                    repeat: false
                }));
                let restored = public(&t);
                assert_eq!(restored.text(), "1a23");
                assert_eq!(restored.selection_utf16(), original);
            }
        }
    }

    #[test]
    fn each_direct_mark_starts_a_fresh_confirmation_handoff() {
        for key in [KeyCode::Escape, KeyCode::Enter] {
            let (mut ui, mut cache, _) = editors_with_text("x");
            let mut t = ui.builtin_text_target(&mut cache).unwrap();
            mark(&mut t, None);
            let stroke = KeyStroke::logical(key.clone(), Default::default());
            for repeat in [false, true] {
                assert!(t.dispatch(InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat
                }));
            }
            if key == KeyCode::Enter {
                t.apply_input(CommitComposition {
                    expected: t.input_status().stamp(),
                    text: "a".into(),
                })
                .unwrap();
            }
            assert!(t.dispatch(InputEvent::KeyUp { stroke }));
            mark(&mut t, None);
            t.apply_input(CommitComposition {
                expected: t.input_status().stamp(),
                text: "b".into(),
            })
            .unwrap();
            let stroke = KeyStroke::logical(KeyCode::Enter, Default::default());
            for repeat in [false, true] {
                let down = InputEvent::KeyDown {
                    stroke: stroke.clone(),
                    repeat,
                };
                assert!(t.ui.tree.ime_owns_input(t.ui.root, &down));
                assert!(t.dispatch(down));
            }
        }
    }

    #[test]
    fn rewritten_selection_must_name_raw_scalar_and_crlf_stops() {
        use fret_core::text::{BeforeInputPolicy, FilterMode, InputCharset};
        let (mut ui, mut cache, [node, _]) = editors_with_text("9");
        ui.tree.set_text_input(
            node,
            Some(TextEditConfig::default().with(|c| c.multiline = true)),
        );
        let policy = BeforeInputPolicy::charset(InputCharset::AsciiDigits, FilterMode::Strip);
        assert!(ui.tree.set_text_before_input(node, Some(policy.clone())));
        let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
        let mut editor = fret_editor::EditorView::from_text("9");
        editor.set_before_input_policy(policy);
        for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
            let stamp = t.input_status().stamp();
            for (text, end) in [("🚀1", 1), ("\r\n1", 1), ("a1", 4)] {
                for selection in [[end, 0], [0, end]] {
                    assert!(
                        t.apply_input(TextInputRequest::replace_range(
                            stamp,
                            Utf16Range::new(0, 0),
                            text,
                            Some(selection)
                        ))
                        .is_err()
                    );
                    assert_eq!(public(t).stamp(), stamp);
                    assert_eq!(public(t).text(), "9");
                }
            }
        }
    }

    fn set_mark(
        t: &mut dyn TextInputTarget,
        text: &str,
        range: Utf16Range,
        selection: [usize; 2],
        clauses: Vec<PreeditClause>,
    ) -> Result<TextInputOutcome, TextInputError> {
        let s = t.input_status().stamp();
        t.apply_input(SetMarkedText {
            expected_target: s.target,
            expected_content: s.content,
            expected_composition: s.composition,
            replace_range_utf16: Some(range),
            text: text.into(),
            relative_selection_utf16: selection,
            clauses,
        })
    }
    #[test]
    fn native_marks_share_explicit_boundaries_and_collapsed_cluster_carets() {
        let value = "🚀a\u{301}👩\u{200d}💻\r\nx";
        let (mut ui, mut cache, [node, _]) = editors_with_text("");
        ui.tree.set_text_input(
            node,
            Some(TextEditConfig::default().with(|c| c.multiline = true)),
        );
        let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
        builtin
            .type_text(builtin.input_status().stamp(), value, 0)
            .unwrap();
        let mut editor = fret_editor::EditorView::from_text(value);
        for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
            assert_eq!(public(t).text(), value);
            for i in [1, 3, 6, 7, 10, 13] {
                let stamp = t.input_status().stamp();
                assert!(
                    set_mark(t, "x", Utf16Range::new(i, i), [0, 0], vec![]).is_err(),
                    "{i}"
                );
                assert_eq!(t.input_status().stamp(), stamp);
            }
            let r = Utf16Range::new(0, 2);
            assert!(set_mark(t, "🚀", r, [1, 1], vec![]).is_err());
            for (text, at) in [("a\u{301}", 1), ("👩\u{200d}💻", 2), ("", 0)] {
                set_mark(t, text, r, [at, at], vec![]).unwrap();
                let p = public(t);
                assert_eq!(p.selection_utf16(), [0, 0]);
                assert_eq!(p.committed_target(), r);
                assert!(p.marked().is_some());
                t.apply_input(CancelComposition {
                    expected: p.stamp(),
                })
                .unwrap();
                assert_eq!(public(t).text(), value);
            }
        }
    }
    #[test]
    fn collapsed_mark_distinguishes_both_neighbors_and_the_exact_splice() {
        for (displayed, original, result) in [
            ((0, 1), (0, 1), "Zbc"),
            ((1, 1), (1, 2), "aZc"),
            ((1, 2), (2, 3), "abZ"),
        ] {
            let (mut ui, mut cache, _) = editors_with_text("abc");
            let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
            let mut editor = fret_editor::EditorView::from_text("abc");
            for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
                let s = t.input_status().stamp();
                t.apply_input(SetSelection {
                    expected_target: s.target,
                    expected_content: s.content,
                    selection_utf16: [2, 1],
                })
                .unwrap();
                for commit in [false, true] {
                    set_mark(t, "", Utf16Range::new(1, 2), [0; 2], vec![]).unwrap();
                    assert_eq!(public(t).text(), "ac");
                    assert_eq!(public(t).marked().unwrap().range(), Utf16Range::new(1, 1));
                    set_mark(
                        t,
                        "Z",
                        Utf16Range::new(displayed.0, displayed.1),
                        [1; 2],
                        vec![],
                    )
                    .unwrap();
                    let p = public(t);
                    assert_eq!(
                        p.committed_target(),
                        Utf16Range::new(original.0, original.1)
                    );
                    assert_eq!(p.text(), result);
                    let expected = p.stamp();
                    if commit {
                        t.apply_input(CommitComposition {
                            expected,
                            text: "Z".into(),
                        })
                        .unwrap();
                        assert_eq!(public(t).text(), result);
                        assert_eq!(public(t).selection_utf16(), [original.1; 2]);
                    } else {
                        t.apply_input(CancelComposition { expected }).unwrap();
                        assert_eq!(public(t).text(), "abc");
                        assert_eq!(public(t).selection_utf16(), [2, 1]);
                    }
                    assert!(!t.has_composition());
                }
            }
            let stroke = KeyStroke::logical(
                KeyCode::Character("z".into()),
                builtin.ui.tree.shortcut_platform().primary_modifiers(),
            );
            assert!(builtin.dispatch(InputEvent::KeyDown {
                stroke,
                repeat: false
            }));
            assert!(editor.undo().unwrap());
            assert_eq!(editor.rope(), "abc");
            for t in [&builtin as &dyn TextInputTarget, &editor] {
                assert_eq!(public(t).text(), "abc");
                assert_eq!(public(t).selection_utf16(), [2, 1]);
            }
        }
    }

    #[test]
    fn invalid_empty_marks_are_rejected_before_mutation() {
        let (mut ui, mut cache, _) = editors_with_text("abc");
        let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
        let mut editor = fret_editor::EditorView::from_text("abc");
        let clause = PreeditClause::new(
            Utf16Range::new(0, 1),
            PreeditClauseStyle::Converted,
            TextDecorationStyle::Solid,
        );
        for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
            t.type_text(t.input_status().stamp(), "!", 1).unwrap();
            let r = Utf16Range::new(1, 2);
            for marked in [false, true] {
                if marked {
                    set_mark(t, "X", r, [1; 2], vec![clause]).unwrap();
                }
                let before = public(t);
                for (selection, clauses) in [([1; 2], vec![]), ([0; 2], vec![clause])] {
                    assert_eq!(
                        set_mark(t, "", r, selection, clauses),
                        Err(TextInputError::InvalidBoundary)
                    );
                    assert_eq!(public(t), before);
                }
            }
        }
    }

    #[test]
    fn joined_flag_caret_round_trips_after_layout() {
        let (mut ui, mut cache, _) = editors_with_text("🇺X🇸");
        let mut editor = fret_editor::EditorView::from_text("🇺X🇸");
        {
            let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
            for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
                set_mark(t, "", Utf16Range::new(2, 3), [0; 2], vec![]).unwrap();
            }
        }
        ui.layout(
            crate::session::SurfaceCoordinates::new([240, 80], 1., 1.).surface(),
            &mut cache,
        )
        .unwrap();
        editor.prepare_frame(fret_core::Rect::new(0., 0., 240., 80.), &mut cache);
        let builtin = ui.builtin_text_target(&mut cache).unwrap();
        for t in [&builtin as &dyn TextInputTarget, &editor] {
            let p = public(t);
            assert_eq!(p.selection_utf16(), [0; 2]);
            assert_eq!(p.marked().unwrap().range(), Utf16Range::new(2, 2));
            let caret = t.bounds_for_range(Utf16Range::new(0, 0)).unwrap().rect();
            assert!(caret.height > 0.);
            let mark = p.marked().unwrap().range();
            assert_eq!(t.bounds_for_range(mark).unwrap().actual(), mark);
            assert_eq!(p.caret_rect().x, caret.x);
            assert_eq!(
                t.position_at_point([caret.x + 0.01, caret.y + caret.height / 2.])
                    .unwrap()
                    .offset_utf16(),
                0
            );
            assert_eq!(
                t.union_bounds_for_range(Utf16Range::new(0, 4))
                    .unwrap()
                    .actual(),
                Utf16Range::new(0, 4)
            );
        }
    }

    #[test]
    fn empty_relative_mark_hides_selection_and_fences_surrounding_deletes() {
        let (mut ui, mut cache, _) = editors_with_text("🇺X🇸");
        let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
        let mut editor = fret_editor::EditorView::from_text("🇺X🇸");
        for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
            let s = t.input_status().stamp();
            t.apply_input(SetSelection {
                expected_target: s.target,
                expected_content: s.content,
                selection_utf16: [3, 2],
            })
            .unwrap();
            for text in ["", "x", ""] {
                let s = t.input_status().stamp();
                t.apply_input(SetMarkedText {
                    expected_target: s.target,
                    expected_content: s.content,
                    expected_composition: s.composition,
                    replace_range_utf16: None,
                    text: text.into(),
                    relative_selection_utf16: [0; 2],
                    clauses: vec![],
                })
                .unwrap();
                assert_eq!(public(t).text(), format!("🇺{text}🇸"));
                assert_eq!(
                    public(t).selection_utf16(),
                    if text.is_empty() { [0; 2] } else { [2; 2] }
                );
                assert_eq!(
                    public(t).marked().unwrap().range(),
                    Utf16Range::new(2, 2 + text.len())
                );
                assert_eq!(public(t).composition_state(), TextCompositionState::Marked);
                assert_eq!(public(t).committed_target(), Utf16Range::new(2, 3));
            }
            for phase in [
                TextCompositionState::Marked,
                TextCompositionState::AwaitingCommit,
            ] {
                let s = t.input_status().stamp();
                assert_eq!(
                    t.apply_input(DeleteSurrounding {
                        expected_target: s.target,
                        expected_content: s.content,
                        expected_composition: s.composition,
                        before_bytes: 4,
                        after_bytes: 0,
                    }),
                    Err(TextInputError::StaleComposition)
                );
                assert_eq!(public(t).composition_state(), phase);
                assert_eq!(public(t).stamp(), s);
                if phase == TextCompositionState::Marked {
                    t.apply_input(ClearMarkedText { expected: s }).unwrap();
                } else {
                    t.apply_input(CancelComposition { expected: s }).unwrap();
                }
            }
            assert_eq!(public(t).text(), "🇺X🇸");
            assert_eq!(public(t).selection_utf16(), [3, 2]);
        }
    }

    #[test]
    fn empty_payloads_cancel_without_deleting_the_committed_target() {
        let (mut ui, mut cache, [node, _]) = editors_with_text("abc");
        assert!(ui.tree.set_text_selection_utf16(node, [2, 1]));
        let mut builtin = ui.builtin_text_target(&mut cache).unwrap();
        let mut editor = fret_editor::EditorView::from_text("abc");
        let s = editor.input_status().stamp();
        editor
            .apply_input(SetSelection {
                expected_target: s.target,
                expected_content: s.content,
                selection_utf16: [2, 1],
            })
            .unwrap();
        for t in [&mut builtin as &mut dyn TextInputTarget, &mut editor] {
            let expected = t.input_status().stamp();
            assert_eq!(
                t.apply_input(InsertText {
                    expected,
                    text: "".into()
                }),
                Ok(TextInputOutcome::Unchanged)
            );
            for clear in [true, false] {
                mark(t, None);
                if clear {
                    t.apply_input(ClearMarkedText {
                        expected: t.input_status().stamp(),
                    })
                    .unwrap();
                    assert_eq!(
                        public(t).composition_state(),
                        TextCompositionState::AwaitingCommit
                    );
                }
                t.apply_input(CommitComposition {
                    expected: t.input_status().stamp(),
                    text: "".into(),
                })
                .unwrap();
                let p = public(t);
                assert_eq!(p.text(), "abc");
                assert_eq!(p.selection_utf16(), [2, 1]);
                assert_eq!(p.composition_state(), TextCompositionState::Idle);
            }
        }
    }

    #[test]
    fn single_line_mark_rebases_clause_offsets_with_directed_selection() {
        let (mut ui, mut cache, _) = editors_with_text("x");
        let mut t = ui.builtin_text_target(&mut cache).unwrap();
        let clause = PreeditClause::new(
            Utf16Range::new(3, 5),
            PreeditClauseStyle::Converted,
            TextDecorationStyle::Solid,
        );
        set_mark(
            &mut t,
            "a\r\n🚀",
            Utf16Range::new(0, 1),
            [5, 3],
            vec![clause],
        )
        .unwrap();
        let p = public(&t);
        assert_eq!(p.text(), "a🚀");
        assert_eq!(p.selection_utf16(), [3, 1]);
        assert_eq!(
            p.marked().unwrap().clauses()[0].range(),
            Utf16Range::new(1, 3)
        );
    }

    #[test]
    fn directed_composition_clear_commit_cancel_and_atomic_splice() {
        let (mut ui, mut cache, [node, _]) = editors_with_text("abcd");
        let mut t = ui.builtin_text_target(&mut cache).unwrap();
        let s = t.input_status().stamp();
        assert_eq!(t.type_text(s, "!", 1), Ok(TextInputOutcome::Applied));
        assert_eq!(public(&t).text(), "abcd!");
        let r = Utf16Range::new(1, 2);
        mark(&mut t, Some(r));
        let p = public(&t);
        assert_eq!(p.selection_utf16(), [3, 1]);
        assert_eq!(p.committed_target(), r);
        t.apply_input(ClearMarkedText {
            expected: p.stamp(),
        })
        .unwrap();
        let p = public(&t);
        assert_eq!(p.composition_state(), TextCompositionState::AwaitingCommit);
        assert!(p.marked().is_none());
        assert_eq!(p.committed_target(), r);
        assert_eq!(p.text(), "abcd!");
        t.apply_input(CommitComposition {
            expected: p.stamp(),
            text: "你".into(),
        })
        .unwrap();
        assert_eq!(public(&t).text(), "a你cd!");
        assert_eq!(public(&t).composition_state(), TextCompositionState::Idle);
        mark(&mut t, Some(r));
        t.apply_input(CancelComposition {
            expected: t.input_status().stamp(),
        })
        .unwrap();
        let p = public(&t);
        assert_eq!(p.text(), "a你cd!");
        assert_eq!(p.composition_state(), TextCompositionState::Idle);
        t.apply_input(TextInputRequest::replace_range(
            p.stamp(),
            r,
            "🚀",
            Some([3, 1]),
        ))
        .unwrap();
        let p = public(&t);
        assert_eq!(p.selection_utf16(), [3, 1]);
        assert_eq!(p.text(), "a🚀cd!");
        assert_eq!(
            t.text_for_range(Utf16Range::new(1, 2)),
            Err(TextInputError::InvalidBoundary)
        );
        assert!(ui.native_preedit_clauses(node).is_empty());
    }
    #[test]
    fn rewritten_replacement_remaps_direction_and_expires_prepared_geometry() {
        use fret_core::text::{BeforeInputPolicy, FilterMode, InputCharset};
        let (mut ui, mut cache, [node, _]) = editors_with_text("99");
        assert!(ui.tree.set_text_before_input(
            node,
            Some(BeforeInputPolicy::charset(
                InputCharset::AsciiDigits,
                FilterMode::Strip
            ))
        ));
        let mut t = ui.builtin_text_target(&mut cache).unwrap();
        let stamp = t.input_status().stamp();
        let range = Utf16Range::new(0, 1);
        t.apply_input(TextInputRequest::replace_range(
            stamp,
            range,
            "a4b5",
            Some([5, 2]),
        ))
        .unwrap();
        assert_eq!(public(&t).text(), "459");
        assert_eq!(public(&t).selection_utf16(), [3, 1]);
        assert_eq!(
            t.bounds_for_range(range),
            Err(TextInputError::PendingLayout)
        );
        assert_eq!(
            t.type_text(stamp, "1", 1),
            Err(TextInputError::StaleContent)
        );
    }
    #[test]
    fn prepared_first_line_union_and_hit_are_read_only() {
        let (mut ui, mut cache, [node, _]) = editors_with_text("ab");
        ui.tree.set_text_input(
            node,
            Some(TextEditConfig::default().with(|c| c.multiline = true)),
        );
        assert!(ui.tree.replace_text_in_range_utf16(
            ui.root,
            node,
            Utf16Range::new(2, 2),
            "\ncd",
            ChangeSource::Keyboard
        ));
        ui.layout(
            crate::session::SurfaceCoordinates::new([240, 80], 1., 1.).surface(),
            &mut cache,
        )
        .unwrap();
        let t = ui.builtin_text_target(&mut cache).unwrap();
        let all = Utf16Range::new(0, 5);
        let first = t.bounds_for_range(all).unwrap();
        let union = t.union_bounds_for_range(all).unwrap();
        assert_eq!(union.actual(), all);
        assert_eq!(first.actual().start, 0);
        assert!((2..=3).contains(&first.actual().end));
        assert!(union.rect().height > first.rect().height);
        let caret = t.bounds_for_range(Utf16Range::new(4, 4)).unwrap().rect();
        assert_eq!(
            t.position_at_point([caret.x, caret.y + caret.height / 2.])
                .unwrap()
                .offset_utf16(),
            4
        );
    }
    #[test]
    fn password_never_exposes_draft_or_ranges() {
        let (mut ui, mut cache, [node, _]) = editors_with_text("private");
        ui.tree.set_text_input(
            node,
            Some(TextEditConfig::default().with(|c| c.ime_purpose = ImePurpose::Password)),
        );
        assert!(crate::ImeOwner::current(&ui).is_none());
        let t = ui.builtin_text_target(&mut cache).unwrap();
        assert!(matches!(
            t.input_projection(),
            TextInputProjection::Protected(_)
        ));
        assert_eq!(
            t.text_for_range(Utf16Range::new(0, 1)),
            Err(TextInputError::Protected)
        );
        assert_eq!(t.position_at_point([0.; 2]), Err(TextInputError::Protected));
    }
    #[test]
    fn retained_binding_accepts_normalizing_receipt() {
        use fret_core::{CommitPolicy, PathId, TextSettlementStatus, WriteBinding};
        let (mut ui, mut cache, [node, _]) = editors_with_text("a");
        ui.tree.set_write_bindings(
            node,
            &[(
                "value".into(),
                WriteBinding {
                    path: PathId(1),
                    commit: CommitPolicy::Change,
                },
            )],
        );
        let mut t = ui.builtin_text_target(&mut cache).unwrap();
        t.type_text(t.input_status().stamp(), "b", 1).unwrap();
        let pending = ui.tree.pending_text_edits(node).next().unwrap();
        let receipt = pending
            .receipt(
                ui.tree.occupant_id(node).unwrap(),
                TextSettlementStatus::Applied { accepted_rev: 7 },
            )
            .with_canonical("AB");
        assert!(ui.tree.settle_text_edit(receipt));
        assert_eq!(ui.tree.text_edit(node).unwrap().draft(), "AB");
    }
    #[test]
    fn mounted_pin_field_and_number_keep_their_edit_channels() {
        use fret_base::BaseRuntime;
        use fret_data::{DataStore, UiValue, parse_blueprint};
        let source = r#"@fret(1)
extern title: String
export component Main() {
    col {
        pin_input(key: "pin", length: 4, pattern: .numeric) {
            text_input(key: "digits") @wire(headless::PinInput::Input) as export part input
            text("") @wire(headless::PinInput::Slot) as export part slot
        }
        field(key: "field", value <=> title using .enter) {
            text_input(key: "name") @wire(headless::Field::Input) as export part input
        }
        drag_number(key: "number", default_value: 12.0) {
            text_input(key: "amount") @wire(headless::DragNumber::Input) as export part input
            row @wire(headless::DragNumber::Handle) as export part handle
        }
    }
}"#;
        for (control, editor) in [("pin", "digits"), ("field", "name"), ("number", "amount")] {
            let mut tree = UiTree::new();
            let mut store = DataStore::new();
            let mut base = BaseRuntime::default();
            let path = store.path("title");
            assert!(store.set(path, "".into()));
            let mount = base
                .mount(
                    &mut tree,
                    &mut store,
                    parse_blueprint(source).unwrap(),
                    "Main",
                    Default::default(),
                )
                .unwrap();
            let root = mount.root();
            let mut ui = HostedSurface::new(tree, store, base, root);
            let mut cache = TextLayoutCache::new();
            cache.register_font_bytes(ttf_noto_sans::REGULAR);
            ui.layout(
                crate::session::SurfaceCoordinates::new([400, 200], 1., 1.).surface(),
                &mut cache,
            )
            .unwrap();
            let node = ui.tree.find_by_key(root, editor).unwrap();
            let id = ui
                .controls
                .control(ui.tree.find_by_key(root, control).unwrap())
                .unwrap();
            assert!(ui.tree.set_focus_in(root, node));
            if control == "number" {
                ui.tree.set_text_editing(node, true);
                assert!(ui.tree.set_text_selection_utf16(node, [1, 2]));
            }
            let mut t = ui.builtin_text_target(&mut cache).unwrap();
            if control == "pin" {
                t.type_text(t.input_status().stamp(), "1x2y345", 1).unwrap();
                assert_eq!(
                    ui.controls.state(id).unwrap().accepted_value().as_str(),
                    Some("1234")
                );
                continue;
            }
            mark(&mut t, None);
            t.apply_input(ClearMarkedText {
                expected: t.input_status().stamp(),
            })
            .unwrap();
            t.apply_input(CommitComposition {
                expected: t.input_status().stamp(),
                text: "9".into(),
            })
            .unwrap();
            if control == "number" {
                assert_eq!(ui.controls.state(id).unwrap().draft_text(), Some("19"));
            }
            ui.tree.finish_ime_key_sequence(root);
            ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                root,
                InputEvent::KeyDown {
                    stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                    repeat: false,
                },
                Default::default(),
            );
            if control == "number" {
                assert_eq!(
                    ui.controls.state(id).unwrap().accepted_value(),
                    &UiValue::F64(19.)
                );
                assert_eq!(
                    ui.controls.state(id).unwrap().reason(),
                    ChangeReason::ImeCommit
                );
            } else {
                assert!(ui.tree.pending_actions().iter().any(|a| matches!(
                    a,
                    UiAction::SetPath {
                        phase: fret_core::EditPhase::Commit,
                        reason: ChangeReason::ImeCommit,
                        ..
                    }
                )));
            }
        }
    }
}
