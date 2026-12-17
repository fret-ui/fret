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

/// A projected frame borrowing the prepared table and caller-owned Gridloom buffers.
/// Use this split phase to measure or defer Fret window assembly.
#[derive(Debug)]
pub struct TableProjection<'a> {
    table: &'a Table,
    frame: GridViewSnapshot<'a>,
    viewport: [f64; 2],
    requested: [f64; 2],
    sticky_groups: bool,
}

/// Caller-owned storage for a synchronous window. Keep one per independent viewport.
/// The returned window borrows only this storage, so source rows remain accessible.
#[derive(Debug, Default)]
pub struct TableWindowBuffers {
    window: Option<TableWindow>,
}

impl TableWindowBuffers {
    pub(crate) fn update(
        &mut self,
        assemble: impl FnOnce(Option<TableWindow>) -> TableWindow,
    ) -> &TableWindow {
        let Self { window } = self;
        let next = assemble(window.take());
        window.insert(next)
    }
}

impl TableProjection<'_> {
    /// Assemble an independent snapshot of this frame.
    pub fn window(&self) -> TableWindow {
        self.assemble(None)
    }

    /// Assemble the same projection into reusable storage.
    pub fn window_into<'b>(&self, buffers: &'b mut TableWindowBuffers) -> &'b TableWindow {
        buffers.update(|previous| self.assemble(previous))
    }

    fn assemble(&self, previous: Option<TableWindow>) -> TableWindow {
        let Self {
            table,
            frame,
            viewport,
            requested,
            sticky_groups,
        } = *self;
        let (mut rows, mut visible_columns, mut header_groups) = previous
            .map(|w| (w.rows, w.columns, w.header_groups))
            .unwrap_or_default();
        let columns = table.column_view();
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
        self.update_rows(&mut rows);
        let [left, center, right] = columns.ranges();
        let panes = [0.0..clip.start, clip.clone(), clip.end..viewport[0]];
        let pinned = |index, pane: &Range<f64>| {
            let span = columns.local_span(
                index..index + 1,
                &clip,
                viewport[0],
                scroll[0],
                table.direction,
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
        visible_columns.clear();
        visible_columns.extend(
            left.clone()
                .map(|index| pinned(index, &panes[0]))
                .chain(center_bands.iter().map(|band| {
                    columns.visible_column(
                        band.display_col as usize,
                        local_px(band.local_x0),
                        band.clip_x0 < band.clip_x1,
                    )
                }))
                .chain(right.clone().map(|index| pinned(index, &panes[2]))),
        );
        let ranges = [left, center_range, right];
        let headers = &table.engine.compiled_headers().rows;
        header_groups.truncate(headers.len());
        header_groups.reserve_exact(headers.len() - header_groups.len());
        for (depth, spans) in headers.iter().enumerate() {
            if depth == header_groups.len() {
                header_groups.push(HeaderRow {
                    depth,
                    cells: Vec::new(),
                });
            }
            let cells = &mut header_groups[depth].cells;
            cells.clear();
            cells.extend(
                ranges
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
                            table.direction,
                        );
                        HeaderCell {
                            kind: table.header_kind(span.kind),
                            pin: ColumnPin::from(span.pin),
                            first_column: first,
                            col_span: end - first,
                            row_span: usize::from(span.row_span),
                            x: band.start,
                            width: band.end - band.start,
                            visible: intersects(pane, &band),
                        }
                    }),
            );
        }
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
            direction: table.direction,
            sticky_groups,
            sticky_inset,
            measurement_revision: table.measurement_revision(),
            row_count: table.projected_rows.len(),
            column_count: columns.solved.cols.len(),
        }
    }
}

/// A logical row band borrowing its record directly from the projected order.
#[derive(Debug, Clone, Copy)]
pub struct VisibleRowRef<'a> {
    row: &'a crate::TableRow,
    index: usize,
    y: f64,
    height: f64,
    sticky: bool,
    visible: bool,
}

impl<'a> VisibleRowRef<'a> {
    pub fn row(self) -> &'a crate::TableRow {
        self.row
    }
    pub fn index(self) -> usize {
        self.index
    }
    pub fn y(self) -> f64 {
        self.y
    }
    pub fn height(self) -> f64 {
        self.height
    }
    pub fn sticky(self) -> bool {
        self.sticky
    }
    pub fn visible(self) -> bool {
        self.visible
    }
}

impl<'a> TableProjection<'a> {
    /// Iterate in display order, including pins and overscan, without copying row identities.
    pub fn rows(&self) -> impl Iterator<Item = VisibleRowRef<'a>> + '_ {
        let frame = &self.frame;
        let sticky = frame.sticky.first();
        let split = sticky.map_or(0, |s| frame.rows.partition_point(|r| r.rank < s.rank));
        let (before, after) = frame.rows.split_at(split);
        // A sticky fragment supersedes its normal band when both are resident.
        let duplicate = sticky
            .zip(after.first())
            .is_some_and(|(s, r)| s.rank == r.rank);
        let normal = |b: &gridloom_core::RowBand| {
            (b.rank, b.local_y0, b.local_y1, false, b.clip_y0 < b.clip_y1)
        };
        before
            .iter()
            .map(normal)
            .chain(sticky.map(|b| (b.rank, b.local_y0, b.local_y1, true, true)))
            .chain(after[usize::from(duplicate)..].iter().map(normal))
            .map(|(rank, top, bottom, sticky, visible)| {
                let index = rank.0 as usize;
                VisibleRowRef {
                    row: &self.table.projected_rows[index],
                    index,
                    y: local_px(top),
                    height: local_px(bottom - top),
                    sticky,
                    visible,
                }
            })
    }

    fn update_rows(&self, rows: &mut Vec<VisibleRow>) {
        let bands = self.rows();
        rows.reserve_exact(bands.size_hint().0.saturating_sub(rows.len()));
        // Align the overlapping run once, after any unchanged pins or sticky row.
        let mut len = 0;
        let mut aligned = false;
        for VisibleRowRef {
            row: source,
            index,
            y,
            height,
            sticky,
            visible,
        } in bands
        {
            if !aligned
                && let Some(old) = rows.get(len)
                && old.index != index
            {
                let tail = &mut rows[len..];
                if index > tail[0].index {
                    let skip = tail.partition_point(|row| row.index < index);
                    tail.rotate_left(skip);
                } else {
                    let skip = (tail[0].index - index).min(tail.len());
                    tail.rotate_right(skip);
                }
                aligned = true;
            }
            if let Some(slot) = rows.get_mut(len) {
                if slot.row != *source {
                    slot.row.clone_from(source);
                }
                slot.index = index;
                slot.y = y;
                slot.height = height;
                slot.sticky = sticky;
                slot.visible = visible;
            } else {
                rows.push(VisibleRow {
                    row: source.clone(),
                    index,
                    y,
                    height,
                    sticky,
                    visible,
                });
            }
            len += 1;
        }
        rows.truncate(len);
    }
}

impl Table {
    /// Feed the resolved scroll back to preserve the first visible data or group key and
    /// intra-row offset. Missing keys use the nearest survivor in prior projected order,
    /// preferring the successor on ties. An empty or disjoint projection starts at zero.
    /// Explicit scroll requests and an active end anchor take precedence.
    pub fn window(&mut self, request: WindowRequest<'_>) -> TableWindow {
        self.plan_window(request, false, None)
    }

    /// Jump to a projected data row or group key, then follow it on subsequent windows.
    /// Returns None for a missing or hidden key. The offset is capped at the last subpixel
    /// and accounts for active sticky group headers so the target row is not occluded.
    pub fn window_at_row(
        &mut self,
        mut request: WindowRequest<'_>,
        key: &crate::TableRowKey,
        intra: SubPx,
    ) -> Option<TableWindow> {
        let (_, viewport_w) = normalize_viewport_extent(request.viewport[0]);
        let (height, _) = normalize_viewport_extent(request.viewport[1]);
        self.update_measurement_width(viewport_w);
        self.prepare_rows();
        let index = self.row_index(key)?;
        request.scroll[1] = self
            .row_scroll_offset(
                index,
                intra,
                u64::from(height),
                u8::from(request.sticky_groups),
                0,
                false,
            )?
            .to_logical_f64();
        Some(self.window_at(request))
    }

    pub(crate) fn row_offset(&self, index: usize, intra: SubPx) -> Option<SubPx> {
        let axis = self.engine.row_axis();
        let rank = index as u64;
        let last = u64::from(axis.height_at(rank)?.saturating_sub(1));
        Some(SubPx(
            axis.prefix(rank)?.0.saturating_add(intra.0.min(last)),
        ))
    }

    pub(crate) fn row_scroll_offset(
        &self,
        index: usize,
        intra: SubPx,
        body_height: u64,
        max_sticky_depth: u8,
        sticky_inset_hint: u64,
        body_occluded: bool,
    ) -> Option<SubPx> {
        let point = self.row_offset(index, intra)?.0;
        let axis = self.engine.row_axis();
        let maximum = axis.total_extent().0.saturating_sub(body_height);
        let Some(spans) = (!body_occluded && max_sticky_depth > 0)
            .then(|| self.engine.prepared().and_then(|view| view.group_spans()))
            .flatten()
        else {
            return Some(SubPx(point.min(maximum)));
        };
        let target_rank = gridloom_core::ViewRank(index as u64);
        let exposed = |scroll: u64| {
            let stack = gridloom_core::group::sticky_stack_at(
                axis,
                spans.spans_by_depth(),
                SubPx(scroll),
                body_height,
                max_sticky_depth,
            );
            let inset = stack
                .layers()
                .iter()
                .find(|layer| layer.rank == target_rank)
                .map_or(stack.sticky_inset_subpx, |layer| layer.clip_start_subpx);
            scroll.saturating_add(inset)
        };
        let guess = point.saturating_sub(sticky_inset_hint).min(maximum);
        let exposed_guess = exposed(guess);
        if exposed_guess == point {
            return Some(SubPx(guess));
        }
        let (mut low, mut high) = if exposed_guess < point {
            (guess, maximum)
        } else {
            (0, guess)
        };
        while low < high {
            let mid = low + (high - low) / 2;
            if exposed(mid) < point {
                low = mid + 1;
            } else {
                high = mid;
            }
        }
        let left = low.saturating_sub(1);
        let scroll = if exposed(left).abs_diff(point) < exposed(low).abs_diff(point) {
            left
        } else {
            low
        };
        Some(SubPx(scroll))
    }

    /// Plans an explicit scroll against the latest geometry, even if the requested
    /// offset equals the last resolved offset.
    pub fn window_at(&mut self, request: WindowRequest<'_>) -> TableWindow {
        self.plan_window(request, true, None)
    }

    pub(crate) fn scroll_was_requested(&self, offset: f64) -> bool {
        self.last_scroll_y
            .is_some_and(|last| offset != last && offset != f64::from(last as f32))
    }

    /// Like [`Self::window`], with the result borrowed from caller-owned storage.
    pub fn window_into<'b>(
        &mut self,
        request: WindowRequest<'_>,
        buffers: &'b mut TableWindowBuffers,
    ) -> &'b TableWindow {
        buffers.update(|previous| self.plan_window(request, false, previous))
    }

    /// Like [`Self::window_at`], with the result borrowed from caller-owned storage.
    pub fn window_at_into<'b>(
        &mut self,
        request: WindowRequest<'_>,
        buffers: &'b mut TableWindowBuffers,
    ) -> &'b TableWindow {
        buffers.update(|previous| self.plan_window(request, true, previous))
    }

    pub(crate) fn plan_window(
        &mut self,
        request: WindowRequest<'_>,
        explicit: bool,
        previous: Option<TableWindow>,
    ) -> TableWindow {
        let mut buffers = std::mem::take(&mut self.frame_buffers);
        let window = self
            .project(request, explicit, &mut buffers)
            .assemble(previous);
        self.frame_buffers = buffers;
        window
    }

    /// Project with the same anchoring policy as [`Self::window`], leaving assembly to the caller.
    pub fn project_window<'a>(
        &'a mut self,
        request: WindowRequest<'_>,
        buffers: &'a mut gridloom_core::FrameBuffers,
    ) -> TableProjection<'a> {
        self.project(request, false, buffers)
    }

    fn project<'a>(
        &'a mut self,
        request: WindowRequest<'_>,
        explicit: bool,
        buffers: &'a mut gridloom_core::FrameBuffers,
    ) -> TableProjection<'a> {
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
        let pending_anchor = self.rows_dirty.then(|| self.reading_position()).flatten();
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
        if self.rows_dirty {
            self.prepare_projection(pending_anchor, None);
        }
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
        buffers.ensure_capacity(
            self.engine
                .frame_requirements()
                .expect("bounded table frame"),
        );
        let snapshot = self
            .engine
            .project_into(buffers)
            .expect("preflighted table frame");
        let at_tail =
            snapshot.scroll.1.0 == snapshot.content_size.1.0.saturating_sub(u64::from(height));
        self.engine.set_anchor_mode(AnchorMode::Anchor);
        self.last_at_tail = at_tail;
        self.last_scroll_x = Some(snapshot.scroll.0.to_logical_f64());
        self.last_scroll_y = Some(snapshot.scroll.1.to_logical_f64());
        TableProjection {
            table: self,
            frame: snapshot,
            viewport,
            requested: scroll,
            sticky_groups,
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
