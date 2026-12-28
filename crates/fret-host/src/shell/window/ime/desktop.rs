//! Translation from a native UTF-16 window to a stamped editor projection.
use super::{HostedSurface, ImeSessionStamp, InputEvent, NodeId, SessionDocRevision, Utf16Range};
use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle, TextInputRequest};
#[cfg(target_os = "macos")]
use fret_platform_macos::PreeditClauseStyle as Style;
#[cfg(target_os = "windows")]
use fret_platform_windows::store::PreeditClauseStyle as Style;

use fret_render::Rect;
use std::ops::Range;

/// Two bounded views of the same post-edit document. Outside the intersection
/// neither view can make a claim about the other's prefix or suffix.
pub(super) struct Window<'a> {
    pub origin: usize,
    pub text: &'a [u16],
    pub selection: [usize; 2],
    pub mark: Option<Range<usize>>,
}
impl Window<'_> {
    fn absolute(&self, i: usize) -> Option<usize> {
        (i <= self.text.len())
            .then(|| self.origin.checked_add(i))
            .flatten()
    }
    #[cfg(target_os = "macos")]
    pub fn primary_matches(&self, actual: &Window<'_>, count: usize) -> bool {
        fn inserted<'a>(w: &Window<'a>, count: usize) -> Option<&'a [u16]> {
            let [a, b] = w.selection;
            if w.mark.is_some() || a != b || count == 0 {
                return None;
            }
            w.text.get(a.checked_sub(count)?..a)
        }
        inserted(self, count).is_some_and(|text| inserted(actual, count) == Some(text))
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
pub(super) struct DesktopLayout {
    mapping: fret_core::SurfaceMapping,
    offset: [f32; 2],
    pub clip: Option<Rect>,
}
#[cfg(any(test, feature = "backend-cpu", feature = "backend-wgpu"))]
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
pub(crate) struct ImeSegment {
    pub(super) stamp: fret_core::text::TextGeometryStamp,
    pub(super) range: Range<usize>,
    pub(super) rect: Rect,
    pub(super) hits: [Option<usize>; 2],
    pub(super) clipped: bool,
}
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
