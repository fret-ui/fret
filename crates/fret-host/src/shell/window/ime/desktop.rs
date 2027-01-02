//! Translation from a native UTF-16 window to a stamped editor projection.
#[cfg(any(target_os = "windows", target_os = "macos"))]
use super::Utf16Range;
#[cfg(all(
    any(test, feature = "backend-cpu", feature = "backend-wgpu"),
    target_os = "macos"
))]
use super::{HostedSurface, NodeId};
#[cfg(any(target_os = "windows", target_os = "macos"))]
use fret_core::text::{PreeditClause, PreeditClauseStyle, TextDecorationStyle};
#[cfg(target_os = "macos")]
use fret_platform_macos::PreeditClauseStyle as Style;
#[cfg(target_os = "windows")]
use fret_platform_windows::PreeditClauseStyle as Style;

#[cfg(any(target_os = "windows", target_os = "macos"))]
use fret_render::Rect;
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::ops::Range;

#[cfg(target_os = "windows")]
pub(in crate::session) fn windows_clauses(
    text: &str,
    selection: Option<[usize; 2]>,
    runs: Vec<fret_platform_windows::Clause>,
) -> Vec<PreeditClause> {
    clauses(
        runs,
        text.encode_utf16().count(),
        selection.map(|[a, b]| Utf16Range::new(a, b)),
    )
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
            offset = [p.layout_bounds().x, p.layout_bounds().y];
            clip = clip.and_then(|c| c.intersection(mapping.physical_rect(p.clip())));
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
    #[cfg(target_os = "macos")]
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

#[cfg(any(target_os = "macos", all(test, target_os = "windows")))]
pub(super) use crate::text_surface::native_ime_request as request;

#[derive(Clone, Debug, PartialEq)]
#[cfg(target_os = "macos")]
pub(crate) struct ImeSegment {
    pub(super) stamp: fret_core::text::TextGeometryStamp,
    pub(super) range: Range<usize>,
    pub(super) rect: Rect,
    pub(super) hits: [Option<usize>; 2],
    pub(super) clipped: bool,
}
#[cfg(target_os = "macos")]
impl crate::ImePublication {
    /// Resolve a bounded neighbourhood while the target's shaped frame is borrowed.
    pub(crate) fn capture_geometry(&mut self, target: &dyn fret_core::text::TextInputTarget) {
        use fret_core::text::TextGeometryPrecision as Precision;
        let stamp = self.input_stamp();
        let mark = self.projection.marked();
        let base = self.projection.window_origin_utf16();
        let text = self.surrounding_text();
        let len = text.encode_utf16().count();
        let [a, b] = self.surrounding_selection_utf16();
        let mut ranges = vec![b..b, a.min(b)..a.max(b)];
        if let Some(m) = mark {
            let start = m.range().start - base;
            ranges.push(start..start);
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
            .filter(|g| g.stamp == self.input_stamp().geometry)
    }
}

#[cfg(test)]
#[cfg(any(target_os = "windows", target_os = "macos"))]
mod tests {
    use super::super::{ImeSessionStamp, InputEvent};
    use super::*;
    use crate::{SurfaceId, session::ImePublication};
    use fret_core::text::TextInputRequest;

    #[test]
    fn custom_ranges_are_absolute_but_clause_and_selection_offsets_are_relative() {
        let (mut ui, _, _, node) = super::super::ime_session_tests::linked_editor(0);
        let expected = ui.custom_ime().unwrap().input_stamp();
        let snapshot = ImePublication::fixture(node, expected, 400, "a😀b", [5, 1]);
        assert_eq!(snapshot.surrounding_selection_utf16(), [3, 1]);
        ui.set_custom_ime(Some(snapshot));
        let stamp = ImeSessionStamp {
            surface: SurfaceId::ROOT,
            occupant: ui.tree.occupant_id(node).unwrap(),
            ime_session_epoch: 7,
            doc_revision: super::super::EditIdentity::custom(expected),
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
        }) = request(&stamp.publication(&ui).unwrap(), &event, replacement, &runs)
        else {
            panic!("missing marked text")
        };
        assert_eq!(replace_range_utf16, Some(Utf16Range::new(401, 403)));
        assert_eq!(relative_selection_utf16, [1, 2]);
        assert_eq!(clauses, runs);
        let insert = InputEvent::TextCommit("字".into());
        assert!(
            matches!(request(&stamp.publication(&ui).unwrap(),&insert,replacement,&[]),Some(TextInputRequest::ReplaceRange{range_utf16,..}) if range_utf16==Utf16Range::new(401,403))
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
                doc_revision: super::super::EditIdentity::custom(stale),
                ..stamp
            };
            assert_eq!(stale.publication(&ui).is_some(), i == 3);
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
    #[cfg(target_os = "macos")]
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
        let mut snap = ImePublication::new(crate::ImeOwner::custom(node, 1, p.stamp().target), p);
        snap.capture_geometry(&view);
        let first = snap.segments().find(|g| g.range == (1..2)).unwrap();
        let later = snap.segments().find(|g| g.range == (4..5)).unwrap();
        assert!(later.rect.x > first.rect.x);
        assert_eq!(later.hits, [Some(4), Some(5)]);
        let mut changed = snap.input_stamp();
        changed.geometry.layout_gen += 1;
        snap.projection = ImePublication::fixture(node, changed, 0, "abcdefgh", [0, 0]).projection;
        assert_eq!(snap.segments().count(), 0);
    }
}
