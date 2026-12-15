use std::ops::Range;

use fret_core::layout::Direction;
use gridloom_core::{
    AnchorMode, DisplayKey, GridViewSnapshot, LayoutDirection, OccurrenceId, RowAxis, SUBPX_PER_PX,
    SubPx, ViewRank,
};

use crate::{
    ColumnPin, HeaderCell, HeaderRow, ScrollAnchor, Table, TableWindow, VisibleRow, WindowRequest,
    columns::intersects, finite, source::RowSource,
};

pub(crate) fn px(value: u64) -> f64 {
    SubPx(value).to_logical_f64()
}

fn local_px(value: i64) -> f64 {
    value as f64 / f64::from(SUBPX_PER_PX)
}

pub(crate) fn subpx(value: f64) -> SubPx {
    SubPx((value * f64::from(SUBPX_PER_PX)).round() as u64)
}

pub(crate) fn subpx_floor(value: f64) -> u64 {
    (value * f64::from(SUBPX_PER_PX)).floor() as u64
}

pub(crate) fn subpx_ceil(value: f64) -> u64 {
    (value * f64::from(SUBPX_PER_PX)).ceil() as u64
}

pub(crate) fn size_subpx(value: f64) -> u32 {
    (subpx(value).0.min(u64::from(u32::MAX)) as u32).max(1)
}

/// Normalizes a viewport extent to the engine's quantized `SubPx` grid so mounted
/// measurement checks and window planning compare identical widths.
pub(crate) fn normalize_viewport_extent(value: f64) -> (u32, f64) {
    let quantized = subpx(finite(value).max(0.0)).0.min(u64::from(u32::MAX)) as u32;
    (quantized, px(u64::from(quantized)))
}

pub(crate) fn layout_direction(direction: Direction) -> LayoutDirection {
    if direction.is_rtl() {
        LayoutDirection::Rtl
    } else {
        LayoutDirection::Ltr
    }
}

pub(crate) fn reveal_band(
    band: Range<f64>,
    total: f64,
    offset: f64,
    viewport: f64,
    leading: f64,
) -> f64 {
    let start = band.start - leading;
    let end = band.end - viewport;
    offset
        .clamp(start.min(end), start.max(end))
        .clamp(0.0, (total - viewport).max(0.0))
}

pub(crate) fn overlapping_rows(axis: &RowAxis, range: Range<f64>) -> Range<usize> {
    if range.is_empty() {
        return 0..0;
    }
    let start = subpx_floor(range.start);
    let end = subpx_ceil(range.end).min(axis.total_extent().0);
    if start >= end {
        return 0..0;
    }
    let (first, _) = axis
        .locate(SubPx(start))
        .expect("start intersects row axis");
    let (last, _) = axis
        .locate(SubPx(end - 1))
        .expect("end intersects row axis");
    first as usize..last as usize + 1
}

impl Table {
    /// Plans both axes and computes sticky positions. Feed the resolved scroll back on the next frame.
    pub fn window(&mut self, request: WindowRequest<'_>) -> TableWindow {
        self.plan_window(request, false)
    }

    /// Plans an explicit scroll against the latest geometry, even if the requested
    /// offset equals the last resolved offset.
    pub fn window_at(&mut self, request: WindowRequest<'_>) -> TableWindow {
        self.plan_window(request, true)
    }

    pub(crate) fn scroll_was_requested(&self, offset: f64) -> bool {
        self.last_scroll_y
            .is_some_and(|last| offset != last && offset != f64::from(last as f32))
    }

    fn plan_window(&mut self, request: WindowRequest<'_>, explicit: bool) -> TableWindow {
        let WindowRequest {
            viewport,
            scroll,
            overscan,
            row_anchor,
            sticky_groups,
            pinned_rows,
        } = request;
        let (width, viewport_w) = normalize_viewport_extent(viewport[0]);
        let (height, viewport_h) = normalize_viewport_extent(viewport[1]);
        let viewport = [viewport_w, viewport_h];
        let scroll = scroll.map(finite);
        self.update_measurement_width(viewport[0]);
        let explicit_y =
            explicit || self.last_scroll_y.is_none() || self.scroll_was_requested(scroll[1]);
        let explicit_x = explicit
            || self
                .last_scroll_x
                .is_none_or(|last| scroll[0] != last && scroll[0] != f64::from(last as f32));
        let follow_tail = !explicit_y && row_anchor == ScrollAnchor::End && self.last_at_tail;
        let mode = if explicit_y {
            AnchorMode::ExplicitJump
        } else if follow_tail {
            AnchorMode::FollowTail
        } else {
            AnchorMode::Anchor
        };
        self.engine.set_anchor_mode(mode);
        let previous = self.engine.viewport();
        self.engine
            .set_viewport(gridloom_core::Viewport {
                width_subpx: width,
                height_subpx: height,
                header_row_height_subpx: 0,
                overscan_cols: u16::try_from(overscan[0]).unwrap_or(u16::MAX),
                overscan_rows: u16::try_from(overscan[1]).unwrap_or(u16::MAX),
                max_sticky_depth: u8::from(sticky_groups),
                direction: layout_direction(self.direction),
                ..previous
            })
            .expect("bounded logical viewport and fixed schema");
        self.prepare_rows();
        let current = self.engine.viewport();
        let x = if explicit_x {
            subpx(scroll[0])
        } else {
            current.scroll_x
        };
        let y = if explicit_y {
            subpx(scroll[1])
        } else if follow_tail {
            SubPx(
                self.engine
                    .row_axis()
                    .total_extent()
                    .0
                    .saturating_sub(u64::from(height)),
            )
        } else {
            current.scroll_y
        };
        if explicit_y || follow_tail || x != current.scroll_x {
            self.engine.scroll_to(x, y, mode);
        }
        let pins = || {
            pinned_rows.iter().filter_map(|key| {
                self.raw
                    .id(key)
                    .map(|id| DisplayKey::Data(OccurrenceId::from_flat_row(id)))
            })
        };
        if !pins().eq(self.pinned_rows.iter().copied()) {
            self.pinned_rows.clear();
            self.pinned_rows.extend(pins());
            let source = RowSource::new(&self.raw, &self.fields, &self.filters);
            self.engine
                .set_resident_keys_with_source(&source, self.pinned_rows.clone())
                .expect("validated table source");
        }
        let mut buffers = std::mem::take(&mut self.frame_buffers);
        buffers.ensure_capacity(
            self.engine
                .frame_requirements()
                .expect("bounded table frame"),
        );
        let snapshot = self
            .engine
            .project_into(&mut buffers)
            .expect("preflighted table frame");
        let at_tail =
            snapshot.scroll.1.0 == snapshot.content_size.1.0.saturating_sub(u64::from(height));
        let window = self.window_from_frame(snapshot, viewport, scroll, sticky_groups);
        self.frame_buffers = buffers;
        self.engine.set_anchor_mode(AnchorMode::Anchor);
        self.last_at_tail = at_tail;
        self.last_scroll_x = Some(window.scroll[0]);
        self.last_scroll_y = Some(window.scroll[1]);
        window
    }

    /// Convert the projected bands and full logical header spans for Fret skins,
    /// which supply header height and receive placeholders and overscan.
    fn window_from_frame(
        &self,
        frame: GridViewSnapshot<'_>,
        viewport: [f64; 2],
        requested: [f64; 2],
        sticky_groups: bool,
    ) -> TableWindow {
        let columns = self.column_view();
        let clip = columns.center_clip(viewport[0]);
        let scroll = [
            frame.scroll.0.to_logical_f64(),
            frame.scroll.1.to_logical_f64(),
        ];
        let content_size = [
            frame.content_size.0.to_logical_f64(),
            frame.content_size.1.to_logical_f64(),
        ];
        let sticky_inset = local_px(frame.sticky_inset_subpx);
        let mut rows: Vec<_> = frame
            .rows
            .iter()
            .map(|band| {
                let index = band.rank.0 as usize;
                VisibleRow {
                    row: self.projected_rows[index].clone(),
                    index,
                    y: local_px(band.local_y0),
                    height: local_px(band.local_y1 - band.local_y0),
                    sticky: false,
                    visible: band.clip_y0 < band.clip_y1,
                }
            })
            .collect();
        if let Some(band) = frame.sticky.first() {
            let index = band.rank.0 as usize;
            let row = VisibleRow {
                row: self.projected_rows[index].clone(),
                index,
                y: local_px(band.local_y0),
                height: local_px(band.local_y1 - band.local_y0),
                sticky: true,
                visible: true,
            };
            match rows.binary_search_by_key(&index, |row| row.index) {
                Ok(slot) => rows[slot] = row,
                Err(slot) => rows.insert(slot, row),
            }
        }
        let [left, center, right] = columns.ranges();
        let panes = [0.0..clip.start, clip.clone(), clip.end..viewport[0]];
        let pinned = |index, pane: &Range<f64>| {
            let span = columns.local_span(
                index..index + 1,
                &clip,
                viewport[0],
                scroll[0],
                self.direction,
            );
            columns.visible_column(index, span.start, intersects(pane, &span))
        };
        let center_bands = &frame.cols[frame.col_splits[1]..frame.col_splits[2]];
        let center_range = center_bands
            .first()
            .zip(center_bands.last())
            .map_or(center.start..center.start, |(first, last)| {
                first.display_col as usize..last.display_col as usize + 1
            });
        let visible_columns = left
            .clone()
            .map(|index| pinned(index, &panes[0]))
            .chain(center_bands.iter().map(|band| {
                columns.visible_column(
                    band.display_col as usize,
                    local_px(band.local_x0),
                    band.clip_x0 < band.clip_x1,
                )
            }))
            .chain(right.clone().map(|index| pinned(index, &panes[2])))
            .collect();
        let ranges = [left, center_range, right];
        let header_groups = self
            .engine
            .compiled_headers()
            .rows
            .iter()
            .enumerate()
            .map(|(depth, spans)| {
                let cells = ranges
                    .iter()
                    .zip(&panes)
                    .filter(|(range, _)| !range.is_empty())
                    .flat_map(|(range, pane)| {
                        let start =
                            spans.partition_point(|span| span.col_end as usize <= range.start);
                        spans[start..]
                            .iter()
                            .take_while(|span| (span.col_start as usize) < range.end)
                            .map(move |span| (span, pane))
                    })
                    .map(|(span, pane)| {
                        let first = span.col_start as usize;
                        let end = span.col_end as usize;
                        let band = columns.local_span(
                            first..end,
                            &clip,
                            viewport[0],
                            scroll[0],
                            self.direction,
                        );
                        HeaderCell {
                            kind: self.header_kind(span.kind),
                            pin: ColumnPin::from(span.pin),
                            first_column: first,
                            col_span: end - first,
                            row_span: usize::from(span.row_span),
                            x: band.start,
                            width: band.end - band.start,
                            visible: intersects(pane, &band),
                        }
                    })
                    .collect();
                HeaderRow { depth, cells }
            })
            .collect();
        TableWindow {
            rows,
            columns: visible_columns,
            header_groups,
            viewport,
            content_size,
            scroll,
            scroll_delta: std::array::from_fn(|axis| scroll[axis] - requested[axis]),
            center_clip: clip,
            center_content: columns.center_content(),
            direction: self.direction,
            sticky_groups,
            sticky_inset,
            measurement_revision: self.measurement_revision(),
            row_count: self.projected_rows.len(),
            column_count: columns.solved.cols.len(),
        }
    }

    pub(crate) fn page_row(&self, index: usize, viewport: f64, forward: bool) -> Option<usize> {
        let axis = self.engine.row_axis();
        let offset = axis.prefix(index as u64)?.0;
        let last = axis.len().checked_sub(1)? as usize;
        let viewport = subpx(viewport).0;
        let next = if forward {
            offset.saturating_add(viewport)
        } else {
            offset.saturating_sub(viewport)
        };
        let next = axis
            .locate(SubPx(next))
            .map_or(last, |(index, _)| index as usize);
        Some(if forward {
            next.max(index.saturating_add(1)).min(last)
        } else {
            next.min(index.saturating_sub(1))
        })
    }

    pub(crate) fn offscreen_row(&self, index: usize, window: &TableWindow) -> Option<VisibleRow> {
        let axis = self.engine.row_axis();
        Some(VisibleRow {
            row: self.projected_rows.get(index)?.clone(),
            index,
            y: axis.prefix(index as u64)?.to_logical_f64() - window.scroll[1],
            height: px(u64::from(axis.height_at(index as u64)?)),
            sticky: false,
            visible: false,
        })
    }

    pub(crate) fn reveal_row(
        &self,
        index: usize,
        scroll: f64,
        viewport: f64,
        sticky: bool,
    ) -> Option<f64> {
        let axis = self.engine.row_axis();
        let group = sticky
            .then(|| {
                let spans = self
                    .engine
                    .prepared()?
                    .group_spans()?
                    .spans_by_depth()
                    .first()?;
                let rank = ViewRank(index as u64);
                let preceding = spans.partition_point(|span| span.start_rank < rank);
                spans
                    .get(preceding.checked_sub(1)?)
                    .filter(|span| span.end_rank > rank)
            })
            .flatten();
        let inset = group
            .and_then(|span| axis.height_at(span.start_rank.0))
            .map_or(0.0, |height| px(u64::from(height)));
        (viewport > inset).then(|| {
            reveal_band(
                axis.prefix(index as u64)
                    .expect("known row rank")
                    .to_logical_f64()
                    ..axis
                        .prefix(index as u64 + 1)
                        .expect("known row rank")
                        .to_logical_f64(),
                axis.total_extent().to_logical_f64(),
                scroll,
                viewport,
                inset,
            )
        })
    }
}
