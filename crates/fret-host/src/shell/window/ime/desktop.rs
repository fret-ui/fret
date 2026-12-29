//! Translation from a native UTF-16 window to a stamped editor projection.
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::{HostedSurface, ImeSessionStamp, InputEvent, NodeId, SessionDocRevision, Utf16Range};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle, TextInputRequest};
#[cfg(target_os = "macos")]
use fret_platform_macos::PreeditClauseStyle as Style;
#[cfg(target_os = "windows")]
use fret_platform_windows::store::PreeditClauseStyle as Style;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use fret_render::Rect;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::ops::Range;

// An independent prediction captured before handing control to the editor.
// The projected mark may hide a different number of committed UTF-16 units.
pub(super) struct ExpectedCommit {
    source: fret_core::TextInputStamp,
    range: fret_core::Utf16Range,
    text: String,
    pub(super) parallel: bool,
}
impl ExpectedCommit {
    pub(super) fn capture(
        s: &crate::CustomImeSnapshot,
        text: &str,
        replacement: Option<fret_core::Utf16Range>,
        direct: bool,
    ) -> Option<Self> {
        let range = match replacement {
            Some(r) => fret_core::Utf16Range::new(
                s.origin_utf16.checked_add(r.start)?,
                s.origin_utf16.checked_add(r.end)?,
            ),
            None => s.committed_target?,
        };
        Some(Self {
            source: s.input_stamp()?,
            range,
            text: text.into(),
            parallel: replacement.is_none() && (s.linked_targets || direct && s.multi_cursor),
        })
    }
    pub(super) fn verify(&self, s: &crate::CustomImeSnapshot) -> bool {
        let Some(receipt) = s.last_receipt.as_ref() else {
            return false;
        };
        let Some(next) = s.input_stamp() else {
            return false;
        };
        !s.is_composing()
            && s.marked_utf16.is_none()
            && next.target == self.source.target
            && next.content.doc_id == self.source.content.doc_id
            && receipt.linked_mirrors() == self.parallel
            && (self.parallel || receipt.prefix_delta_utf16() == 0)
            && receipt.source_stamp() == self.source
            && receipt.result_revision() == next.content.doc_rev
            && receipt.result_revision() == s.doc_revision()
            && receipt.result_revision() != self.source.content.doc_rev
            && receipt.primary_replaced_utf16() == self.range
            && receipt.inserted_text() == self.text
            && s.surrounding_selection_utf16()
                .map(|p| s.origin_utf16.checked_add(p))
                == receipt.post_primary_selection_utf16().map(Some)
    }
}

/// Translate a TSF prediction back into the reconciled document. Only offsets
/// inside the primary insertion have a provable displacement across mirrors.
#[cfg(any(test, target_os = "windows"))]
pub(super) fn post_selection(
    s: &crate::CustomImeSnapshot,
    origin: usize,
    selection: [usize; 2],
    receipt: Option<&fret_core::text::TextInputCommitReceipt>,
) -> Option<[usize; 2]> {
    let [Some(a), Some(b)] = selection.map(|i| origin.checked_add(i)) else {
        return None;
    };
    let Some(r) = receipt else {
        return Some([a, b]);
    };
    let start = r.primary_replaced_utf16().start;
    let end = start.checked_add(r.inserted_text().encode_utf16().count())?;
    if [a, b] == [end; 2] {
        return Some(r.post_primary_selection_utf16());
    }
    let map = |i: usize| {
        if !(start..=end).contains(&i) {
            return None;
        }
        let pos = i.checked_add_signed(r.prefix_delta_utf16())?;
        let local = pos.checked_sub(s.origin_utf16)?;
        let mut n = 0;
        for c in s.surrounding_text().chars() {
            if n >= local {
                break;
            }
            n += c.len_utf16();
        }
        (n == local).then_some(pos)
    };
    Some([map(a)?, map(b)?])
}

/// Two bounded views of the same post-edit document. Outside the intersection
/// neither view can make a claim about the other's prefix or suffix.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) struct Window<'a> {
    pub origin: usize,
    pub text: &'a [u16],
    pub selection: [usize; 2],
    pub mark: Option<Range<usize>>,
}
#[cfg(any(target_os = "windows", target_os = "macos"))]
impl Window<'_> {
    fn absolute(&self, i: usize) -> Option<usize> {
        (i <= self.text.len())
            .then(|| self.origin.checked_add(i))
            .flatten()
    }
    pub fn agrees(&self, actual: &Window<'_>) -> bool {
        let endpoints = |w: &Window<'_>| -> Option<_> {
            let [a, b] = w.selection;
            let mark = match &w.mark {
                Some(r) => Some(w.absolute(r.start)?..w.absolute(r.end)?),
                None => None,
            };
            Some(([w.absolute(a)?, w.absolute(b)?], mark))
        };
        let Some(expected) = endpoints(self) else {
            return false;
        };
        if endpoints(actual) != Some(expected) {
            return false;
        }
        let start = self.origin.max(actual.origin);
        let Some(end) = self
            .absolute(self.text.len())
            .zip(actual.absolute(actual.text.len()))
            .map(|(a, b)| a.min(b))
        else {
            return false;
        };
        start <= end
            && self.text[start - self.origin..end - self.origin]
                == actual.text[start - actual.origin..end - actual.origin]
    }
}

#[cfg(target_os = "windows")]
pub(in crate::session) fn windows_clauses(
    text: &str,
    selection: Option<(usize, usize)>,
    runs: Vec<(Range<usize>, Style)>,
) -> Vec<PreeditClause> {
    let units = |i| text.get(..i).map(|t| t.encode_utf16().count());
    let directed = selection.and_then(|(a, b)| Some(Utf16Range::new(units(a)?, units(b)?)));
    clauses(runs, text.encode_utf16().count(), directed)
}

/// Split at both attribute edges and the directed selection's endpoints.
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn clauses(
    mut runs: Vec<(Range<usize>, Style)>,
    len: usize,
    selection: Option<Utf16Range>,
) -> Vec<PreeditClause> {
    let selected = selection.map_or(0..0, |r| r.start.min(r.end)..r.start.max(r.end));
    if runs.is_empty() && !selected.is_empty() {
        runs.push((0..len, Style::Raw));
    }
    let mut result = Vec::new();
    let mut emit = |r: Range<usize>, style| {
        if r.is_empty() {
            return;
        }
        if selected.is_empty() {
            result.push(clause((r, style)));
            return;
        }
        let a = selected.start.clamp(r.start, r.end);
        let b = selected.end.clamp(r.start, r.end);
        let outside = if style == Style::TargetSelected {
            Style::Converted
        } else {
            style
        };
        for (part, kind) in [
            (r.start..a, outside),
            (a..b, Style::TargetSelected),
            (b..r.end, outside),
        ] {
            if !part.is_empty() {
                result.push(clause((part, kind)));
            }
        }
    };
    let mut cursor = 0;
    for (r, style) in runs {
        if r.start < cursor || r.end > len || r.is_empty() {
            continue;
        }
        emit(cursor..r.start, Style::Raw);
        cursor = r.end;
        emit(r, style);
    }
    if cursor != 0 {
        emit(cursor..len, Style::Raw);
    }
    result
}

#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) struct DesktopLayout {
    mapping: fret_core::SurfaceMapping,
    offset: [f32; 2],
    pub clip: Option<Rect>,
}
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
#[cfg(any(target_os = "windows", target_os = "macos"))]
impl DesktopLayout {
    pub fn new(
        mapping: fret_core::SurfaceMapping,
        pane: Option<fret_dockspace::PanePlacement>,
    ) -> Self {
        let mut clip = Some(mapping.physical_content_rect());
        let mut offset = [0.; 2];
        if let Some(p) = pane {
            offset = [p.layout_bounds.x, p.layout_bounds.y];
            clip = clip.and_then(|c| c.intersection(mapping.physical_rect(p.clip)));
        }
        Self {
            mapping,
            offset,
            clip,
        }
    }
    pub fn physical(&self, r: Rect) -> Rect {
        self.mapping.physical_rect(r.translated(self.offset))
    }
    #[cfg(target_os = "windows")]
    pub fn local(&self, point: [f32; 2]) -> [f32; 2] {
        let [x, y] = self.mapping.logical_point(point);
        [x - self.offset[0], y - self.offset[1]]
    }
    pub fn bounds(&self, rect: Rect) -> Option<(Rect, bool)> {
        let mut rect = self.physical(rect);
        rect.width = rect.width.max(1.);
        if ![rect.x, rect.y, rect.width, rect.height]
            .into_iter()
            .all(f32::is_finite)
        {
            return None;
        }
        let clip = self.clip?;
        let clipped = rect.x < clip.x
            || rect.y < clip.y
            || rect.x + rect.width > clip.x + clip.width
            || rect.y + rect.height > clip.y + clip.height;
        Some((rect.intersection(clip)?, clipped))
    }
    pub fn for_node(mut self, ui: &HostedSurface, node: NodeId) -> Self {
        let mut ancestor = Some(node);
        while let (Some(parent), Some(view)) = (ancestor, self.clip) {
            let [x, y] = if parent == node {
                [true, true]
            } else {
                ui.tree.clip_axes(parent)
            };
            if x || y {
                self.clip = ui.tree.visual_bounds(parent).and_then(|r| {
                    let bounds = self.physical(r);
                    view.intersection(Rect::new(
                        if x { bounds.x } else { view.x },
                        if y { bounds.y } else { view.y },
                        if x { bounds.width } else { view.width },
                        if y { bounds.height } else { view.height },
                    ))
                });
            }
            ancestor = ui.tree.layout_box_parent(parent);
        }
        self
    }
}

/// Keep the insertion point distinct from the candidate's entire marked span.
#[cfg(any(feature = "backend-cpu", feature = "backend-wgpu"))]
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn caret_query(
    ui: &HostedSurface,
    text: &mut fret_core::text::TextLayoutCache,
) -> Option<fret_core::ImeQuery> {
    let mut query = super::ime_query_for(ui, text)?;
    if let Some(s) = ui.custom_ime().filter(|s| s.node() == query.node) {
        query.cursor_area = s.cursor_area();
    }
    Some(query)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn draft_and_selection(ui: &HostedSurface, node: NodeId) -> Option<(&str, [usize; 2])> {
    if let Some(edit) = ui.tree.text_edit(node) {
        let selection = edit.selection();
        let caret = edit.caret();
        let anchor = if caret == selection.start {
            selection.end
        } else {
            selection.start
        };
        return Some((
            edit.draft(),
            [edit.utf16_at_byte(anchor)?, edit.utf16_at_byte(caret)?],
        ));
    }
    let custom = ui.custom_ime().filter(|s| s.node() == node)?;
    Some((
        custom.surrounding_text(),
        custom.surrounding_selection_utf16(),
    ))
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(in crate::session) fn clause((range, style): (std::ops::Range<usize>, Style)) -> PreeditClause {
    let style = match style {
        Style::Raw => PreeditClauseStyle::Raw,
        Style::Converted => PreeditClauseStyle::Converted,
        Style::TargetSelected => PreeditClauseStyle::TargetSelected,
        Style::Error => PreeditClauseStyle::Error,
    };
    let decoration = if style == PreeditClauseStyle::Error {
        TextDecorationStyle::Wavy
    } else {
        TextDecorationStyle::Solid
    };
    PreeditClause::new(Utf16Range::new(range.start, range.end), style, decoration)
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(super) fn custom_request(
    ui: &HostedSurface,
    stamp: ImeSessionStamp,
    event: &InputEvent,
    replacement: Option<Utf16Range>,
    clauses: &[PreeditClause],
) -> Option<TextInputRequest> {
    use TextInputRequest::*;
    let SessionDocRevision::Custom(_, Some(expected)) = stamp.doc_revision else {
        return None;
    };
    let snap = ui.custom_ime().filter(|s| {
        s.node() == stamp.occupant.node
            && s.input_stamp().map(super::edit_stamp) == Some(super::edit_stamp(expected))
    })?;
    let expected = snap.input_stamp()?;
    let range = if let Some(r) = replacement {
        Some(Utf16Range::new(
            snap.origin_utf16.checked_add(r.start)?,
            snap.origin_utf16.checked_add(r.end)?,
        ))
    } else {
        None
    };
    match event {
        InputEvent::ImePreedit {
            text,
            selection_utf16,
        } if !text.is_empty() => Some(SetMarkedText {
            expected_target: expected.target,
            expected_content: expected.content,
            expected_composition: expected.composition,
            replace_range_utf16: range,
            text: text.as_str().into(),
            relative_selection_utf16: selection_utf16
                .map_or_else(|| [text.encode_utf16().count(); 2], |r| [r.start, r.end]),
            clauses: clauses.to_vec(),
        }),
        InputEvent::TextCommit(text) if range.is_some() => Some(ReplaceRange {
            expected_target: expected.target,
            expected_content: expected.content,
            range_utf16: range?,
            text: text.as_str().into(),
        }),
        _ => crate::text_surface::ime_request(snap, event),
    }
}

#[derive(Clone, Debug, PartialEq)]
#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) struct ImeSegment {
    pub(super) stamp: fret_core::text::TextGeometryStamp,
    pub(super) range: Range<usize>,
    pub(super) rect: Rect,
    pub(super) hits: [Option<usize>; 2],
    pub(super) clipped: bool,
}
#[cfg(any(target_os = "windows", target_os = "macos"))]
impl crate::CustomImeSnapshot {
    /// Resolve a bounded neighbourhood while the target's shaped frame is borrowed.
    pub(crate) fn capture_geometry(
        &mut self,
        target: &dyn fret_core::text::TextInputTarget,
        mark: Option<&fret_core::text::MarkedRange>,
    ) {
        use fret_core::text::TextGeometryPrecision as Precision;
        let Some(stamp) = self.input_stamp() else {
            return;
        };
        let base = self.origin_utf16;
        let text = self.surrounding_text();
        let len = text.encode_utf16().count();
        let [a, b] = self.surrounding_selection_utf16();
        let mut ranges = vec![b..b, a.min(b)..a.max(b)];
        if let Some(m) = mark {
            let start = m.range().start - base;
            ranges.push(start..m.range().end - base);
            ranges.extend(
                m.clauses()
                    .iter()
                    .take(16)
                    .map(|c| start + c.range().start..start + c.range().end),
            );
        }
        let cells = ranges.len();
        let mut offset = 0;
        for ch in text.chars() {
            let next = offset + ch.len_utf16();
            if offset.abs_diff(b) <= 16 {
                ranges.push(offset..next);
            }
            if offset > b + 16 {
                break;
            }
            offset = next;
        }
        for range in &ranges {
            if self.geometry.iter().any(|g| g.range == *range) {
                continue;
            }
            let Ok(answer) =
                target.bounds_for_range(Utf16Range::new(base + range.start, base + range.end))
            else {
                continue;
            };
            let actual = answer.actual();
            if actual.start != base + range.start
                || actual.end > base + range.end
                || actual.end < actual.start
                || matches!(
                    answer.precision(),
                    Precision::Pending | Precision::Estimated
                )
            {
                continue;
            }
            let rect = answer.rect();
            let covered = actual.start - base..actual.end - base;
            // Bounding a long selection does not qualify its interior for hit testing.
            let cell = ranges[cells..].contains(&covered);
            let hits = [0.25, 0.75].map(|t| {
                if !cell {
                    return None;
                }
                let hit = target
                    .position_at_point([rect.x + rect.width * t, rect.y + rect.height * 0.5])
                    .ok()?;
                if hit.precision() != Precision::Exact {
                    return None;
                }
                hit.offset_utf16().checked_sub(base).filter(|&i| i <= len)
            });
            self.geometry.push(ImeSegment {
                stamp: stamp.geometry,
                range: covered,
                rect,
                hits,
                clipped: answer.precision() == Precision::Clipped,
            });
        }
        self.geometry.sort_by_key(|g| g.range.len());
    }
    #[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
    pub(super) fn segments(&self) -> impl Iterator<Item = &ImeSegment> {
        self.geometry
            .iter()
            .filter(|g| self.input_stamp().is_some_and(|s| g.stamp == s.geometry))
    }
}

#[cfg(test)]
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tests {
    use super::*;
    use crate::{SurfaceId, session::CustomImeSnapshot};

    #[test]
    fn custom_ranges_are_absolute_but_clause_and_selection_offsets_are_relative() {
        let (mut ui, _, [node, _]) = super::super::ime_session_tests::editors_with_text("");
        let expected = fret_core::TextInputStamp::default();
        let mut snapshot =
            CustomImeSnapshot::new(node, 0, 1, Default::default()).with_surrounding("a😀b", 5, 1);
        snapshot.origin_utf16 = 400;
        snapshot.stamp = Some(expected);
        assert_eq!(snapshot.surrounding_selection_utf16(), [3, 1]);
        ui.set_custom_ime(Some(snapshot));
        let stamp = ImeSessionStamp {
            surface: SurfaceId::ROOT,
            occupant: ui.tree.occupant_id(node).unwrap(),
            ime_session_epoch: 7,
            doc_revision: SessionDocRevision::Custom(0, Some(expected)),
        };
        let event = InputEvent::ImePreedit {
            text: "文a".into(),
            selection_utf16: Some(Utf16Range::new(1, 2)),
        };
        let runs = [
            clause((0..1, Style::Converted)),
            clause((1..2, Style::Error)),
        ];
        let replacement = Some(Utf16Range::new(1, 3));
        let Some(TextInputRequest::SetMarkedText {
            replace_range_utf16,
            relative_selection_utf16,
            clauses,
            ..
        }) = custom_request(&ui, stamp, &event, replacement, &runs)
        else {
            panic!("missing marked text")
        };
        assert_eq!(replace_range_utf16, Some(Utf16Range::new(401, 403)));
        assert_eq!(relative_selection_utf16, [1, 2]);
        assert_eq!(clauses, runs);
        let insert = InputEvent::TextCommit("字".into());
        assert!(
            matches!(custom_request(&ui,stamp,&insert,replacement,&[]),Some(TextInputRequest::ReplaceRange{range_utf16,..}) if range_utf16==Utf16Range::new(401,403))
        );
        for i in 0..4 {
            let mut stale = expected;
            match i {
                0 => stale.target.session_gen += 1,
                1 => stale.content.window_rev += 1,
                2 => stale.composition.composition_gen += 1,
                _ => stale.geometry.layout_gen += 1,
            }
            let stale = ImeSessionStamp {
                doc_revision: SessionDocRevision::Custom(0, Some(stale)),
                ..stamp
            };
            assert_eq!(
                custom_request(&ui, stale, &insert, replacement, &[]).is_some(),
                i == 3
            );
        }
    }

    #[test]
    fn exact_selection_splits_attribute_runs_in_either_direction() {
        for (a, b) in [(1, 4), (4, 1)] {
            let result = clauses(
                vec![(0..3, Style::Converted), (3..5, Style::Raw)],
                5,
                Some(Utf16Range::new(a, b)),
            );
            assert_eq!(
                result,
                [
                    clause((0..1, Style::Converted)),
                    clause((1..3, Style::TargetSelected)),
                    clause((3..4, Style::TargetSelected)),
                    clause((4..5, Style::Raw))
                ]
            );
        }
    }

    #[test]
    fn projected_editor_geometry_has_real_coverage_and_expires_on_reflow() {
        use fret_core::text::{TextInputProjection, TextInputTarget, TextTargetStamp};
        let (ui, mut cache, [node, _]) = super::super::ime_session_tests::editors_with_text("abc");
        let mut view = fret_editor::EditorView::from_text("abcdefgh");
        view.set_focused(true, 0);
        view.attach_input(TextTargetStamp::new(
            1,
            1,
            ui.tree.seat_stamp(fret_core::SeatId::PRIMARY),
        ));
        view.prepare_frame(Rect::new(0., 0., 400., 200.), &mut cache);
        let TextInputProjection::Public(p) = view.input_projection() else {
            panic!()
        };
        let mut snap =
            CustomImeSnapshot::new(node, 0, 1, p.caret_rect()).with_surrounding(p.text(), 0, 0);
        snap.stamp = Some(p.stamp());
        snap.capture_geometry(&view, None);
        let first = snap.segments().find(|g| g.range == (1..2)).unwrap();
        let later = snap.segments().find(|g| g.range == (4..5)).unwrap();
        assert!(later.rect.x > first.rect.x);
        assert_eq!(later.hits, [Some(4), Some(5)]);
        snap.stamp.as_mut().unwrap().geometry.layout_gen += 1;
        assert_eq!(snap.segments().count(), 0);
    }

    #[test]
    fn overlap_accepts_real_editor_windows_and_detects_rewrites() {
        use fret_core::text::{TextInputProjection, TextInputTarget, TextTargetStamp};
        use fret_editor::{SelectionRange, SelectionSet};
        let (ui, mut cache, _) = super::super::ime_session_tests::editors_with_text("abc");
        for at in [0, 10000, 20000] {
            let mut view = fret_editor::EditorView::from_text(&"a".repeat(20000));
            view.set_focused(true, 0);
            view.attach_input(TextTargetStamp::new(
                1,
                1,
                ui.tree.seat_stamp(fret_core::SeatId::PRIMARY),
            ));
            view.set_selection(SelectionSet::from_ranges(
                [SelectionRange::caret(at)],
                0,
                view.rope(),
            ));
            let bounds = Rect::new(0., 0., 400., 200.);
            view.prepare_frame(bounds, &mut cache);
            for value in ["ni", "你"] {
                let TextInputProjection::Public(p) = view.input_projection() else {
                    panic!()
                };
                let stamp = p.stamp();
                let origin = p.window_origin_utf16();
                let local = at - origin;
                let mut expected: Vec<_> = p.text().encode_utf16().collect();
                let end = local + value.encode_utf16().count();
                let marking = p.marked().is_none();
                let request = if marking {
                    TextInputRequest::SetMarkedText {
                        expected_target: stamp.target,
                        expected_content: stamp.content,
                        expected_composition: stamp.composition,
                        replace_range_utf16: None,
                        text: value.into(),
                        relative_selection_utf16: [2, 2],
                        clauses: vec![],
                    }
                } else {
                    TextInputRequest::CommitComposition {
                        expected: stamp,
                        text: value.into(),
                    }
                };
                expected.splice(
                    local..local + if marking { 0 } else { 2 },
                    value.encode_utf16(),
                );
                view.apply_input(request).unwrap();
                view.prepare_frame(bounds, &mut cache);
                let TextInputProjection::Public(after) = view.input_projection() else {
                    panic!()
                };
                let base = after.window_origin_utf16();
                let mut actual: Vec<_> = after.text().encode_utf16().collect();
                let predicted = Window {
                    origin,
                    text: &expected,
                    selection: [end; 2],
                    mark: marking.then_some(local..end),
                };
                let agrees = |units: &[u16]| {
                    predicted.agrees(&Window {
                        origin: base,
                        text: units,
                        selection: after.selection_utf16().map(|i| i - base),
                        mark: after
                            .marked()
                            .map(|m| m.range().start - base..m.range().end - base),
                    })
                };
                assert!(
                    agrees(&actual),
                    "at={at} value={value} origins={origin} -> {base}"
                );
                actual[at - base] = 90;
                assert!(!agrees(&actual));
            }
            assert_eq!(
                view.rope().to_string(),
                format!("{}你{}", "a".repeat(at), "a".repeat(20000 - at))
            );
        }
    }
}

#[test]
fn linked_receipts_check_the_primary_and_reject_stale_marks() {
    use fret_core::text::{TextInputCommitReceipt, TextInputStamp, Utf16Range};
    let (ui, _, _) = super::ime_session_tests::editors_with_text("");
    let mut source = TextInputStamp::default();
    source.content.doc_rev = 1;
    let mut next = source;
    next.content.doc_rev = 2;
    let large = "猫".repeat(20000);
    for value in ["值🚀", "", "y", large.as_str()] {
        let range = Utf16Range::new(10, 11);
        let mut before = crate::CustomImeSnapshot::new(ui.root, 1, 1, Default::default());
        before.stamp = Some(source);
        before.committed_target = Some(range);
        before.linked_targets = true;
        let expected = ExpectedCommit::capture(&before, value, None, false).unwrap();
        for delta in [0, 5] {
            let end = 10 + delta + value.encode_utf16().count();
            let mut actual = crate::CustomImeSnapshot::new(ui.root, 2, 1, Default::default())
                .with_surrounding("z", 0, 0);
            actual.stamp = Some(next);
            actual.origin_utf16 = end;
            let receipt = |text: String| {
                TextInputCommitReceipt::new(source, 2, range, text, [end; 2], delta as isize, true)
            };
            actual.last_receipt = Some(receipt(format!("!{value}")));
            assert!(!expected.verify(&actual));
            actual.last_receipt = Some(receipt(value.into()));
            assert!(expected.verify(&actual));
            actual = actual.with_surrounding("z", 0, 1);
            assert!(!expected.verify(&actual));
            actual = actual.with_surrounding("z", 0, 0);
            actual.marked_utf16 = Some(0..1);
            assert!(!expected.verify(&actual));
        }
    }
}

#[test]
fn tsf_non_end_selection_requires_provable_displacement() {
    let (ui, _, _) = super::ime_session_tests::editors_with_text("");
    let mut s = crate::CustomImeSnapshot::new(ui.root, 2, 1, Default::default())
        .with_surrounding("猫abcd", 0, 0);
    s.multi_cursor = true;
    assert_eq!(post_selection(&s, 0, [0, 2], None), Some([0, 2]));
    let r = fret_core::text::TextInputCommitReceipt::new(
        Default::default(),
        2,
        fret_core::Utf16Range::new(1, 2),
        "abc".into(),
        [5; 2],
        1,
        true,
    );
    assert_eq!(post_selection(&s, 0, [3, 1], Some(&r)), Some([4, 2]));
    assert_eq!(post_selection(&s, 0, [0, 1], Some(&r)), None);
    assert_eq!(post_selection(&s, usize::MAX, [1, 2], Some(&r)), None);
}

#[test]
fn synchronous_host_approval_verifies_the_original_linked_request() {
    use crate::session::HostApp;
    use fret_core::text::TextInputRequest;
    let (mut ui, mut cache, mut app, node) = super::ime_session_tests::hosted_linked_editor();
    let surface = crate::SurfaceId::ROOT;
    let mark = crate::text_surface::ime_request(
        ui.custom_ime().unwrap(),
        &fret_core::InputEvent::ImePreedit {
            text: "拼".into(),
            selection_utf16: None,
        },
    )
    .unwrap();
    assert!(app.custom_text_input(surface, &mut ui, node, mark));
    app.sync_custom_ime(surface, &mut ui, &mut cache);
    let before = ui.custom_ime().unwrap();
    let expected = before.input_stamp().unwrap();
    let prediction = ExpectedCommit::capture(before, "q", None, false).unwrap();
    assert!(app.custom_text_input(
        surface,
        &mut ui,
        node,
        TextInputRequest::CommitComposition {
            expected,
            text: "q".into()
        }
    ));
    app.sync_custom_ime(surface, &mut ui, &mut cache);
    assert!(prediction.verify(ui.custom_ime().unwrap()));
    let mut missing = ui.custom_ime().unwrap().clone();
    missing.last_receipt = None;
    assert!(!prediction.verify(&missing));
    assert_eq!(app.0.rope(), "q|q");
}

#[test]
fn native_verification_rejects_a_selection_only_rewrite() {
    use crate::session::HostApp;
    use fret_core::text::{TextInputRequest, TextInputTarget};
    use fret_editor::{
        EditorStore, EditorView, SelectionSet, SettlementMode, TransactionRejection,
        TransactionRewrite, TransactionRewriter, TransactionView,
    };
    struct ResetCaret;
    impl TransactionRewriter for ResetCaret {
        fn rewrite(
            &self,
            v: &TransactionView<'_>,
        ) -> Result<Option<TransactionRewrite>, TransactionRejection> {
            Ok(Some(
                TransactionRewrite::new(v.transaction().changes().clone())
                    .with_selection(SelectionSet::caret(0)),
            ))
        }
    }
    let (mut ui, mut cache, mut app, node) = super::ime_session_tests::linked_editor(0);
    let surface = crate::SurfaceId::ROOT;
    let target = app.0.input_status().stamp().target;
    let mut store = EditorStore::new();
    let doc = store.open_document("", SettlementMode::Standalone);
    let key = store.open_view(doc).unwrap();
    store.add_rewriter(ResetCaret);
    app.0 = EditorView::from_store(std::rc::Rc::new(std::cell::RefCell::new(store)), key).unwrap();
    app.0.attach_input(target);
    app.sync_custom_ime(surface, &mut ui, &mut cache);
    let before = ui.custom_ime().unwrap();
    let prediction = ExpectedCommit::capture(before, "q", None, false).unwrap();
    let request = TextInputRequest::InsertText {
        expected: before.input_stamp().unwrap(),
        text: "q".into(),
    };
    assert!(app.custom_text_input(surface, &mut ui, node, request));
    app.sync_custom_ime(surface, &mut ui, &mut cache);
    let actual = ui.custom_ime().unwrap();
    assert_eq!(actual.surrounding_text(), "q");
    assert_eq!(actual.surrounding_selection_utf16(), [0, 0]);
    assert!(actual.expects_receipt && actual.last_receipt.is_none());
    assert!(!prediction.verify(actual));
}

#[test]
fn single_cursor_receipt_catches_invisible_prefix_rewrite() {
    use crate::session::HostApp;
    use fret_core::text::{BeforeInputDecision, TextInputRequest, TextInputTarget};
    let surface = crate::SurfaceId::ROOT;
    let value = "a".repeat(32768);
    for mode in 0..5 {
        let (mut ui, mut cache, mut app, node) = super::ime_session_tests::linked_editor(0);
        let stamp = app.0.input_status().stamp();
        app.0 = fret_editor::EditorView::default();
        app.0.attach_input(stamp.target);
        let mut changed = value.clone();
        changed.replace_range(..1, "b");
        app.0
            .set_before_input_hook(move |_| BeforeInputDecision::Replace(changed.as_str().into()));
        if mode >= 3 {
            app.0
                .ime_begin_or_update(fret_editor::ActivePreedit::new(
                    0,
                    &value,
                    value.len()..value.len(),
                ))
                .unwrap();
        }
        app.sync_custom_ime(surface, &mut ui, &mut cache);
        let before = ui.custom_ime().unwrap();
        assert!(before.expects_receipt && !before.linked_targets);
        let expected = before.input_stamp().unwrap();
        let range_utf16 = fret_core::Utf16Range::new(0, 0);
        let prediction = ExpectedCommit::capture(
            before,
            &value,
            (mode == 2).then_some(range_utf16),
            mode == 0,
        )
        .unwrap();
        let text = value.as_str().into();
        if mode == 0 {
            app.0.type_text(expected, &value, 0).unwrap();
        } else {
            let request = match mode {
                1 => TextInputRequest::InsertText { expected, text },
                2 => TextInputRequest::ReplaceRange {
                    expected_target: expected.target,
                    expected_content: expected.content,
                    range_utf16,
                    text,
                },
                3 => TextInputRequest::CommitComposition { expected, text },
                _ => TextInputRequest::UnmarkText { expected },
            };
            assert!(app.custom_text_input(surface, &mut ui, node, request));
        }
        app.sync_custom_ime(surface, &mut ui, &mut cache);
        let actual = ui.custom_ime().unwrap();
        assert!(actual.origin_utf16 > 0 && actual.surrounding_text().bytes().all(|b| b == b'a'));
        let receipt = actual.last_receipt.as_ref().unwrap();
        assert_eq!(receipt.inserted_text().len(), value.len());
        assert!(receipt.inserted_text().starts_with('b'));
        assert!(!prediction.verify(actual));
    }
}
