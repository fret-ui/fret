use std::ops::Range;

use fret_core::layout::Direction;
use gridloom_core::{
    AnchorMode, ColBand, DisplayKey, GridViewSnapshot, LayoutDirection, OccurrenceId, PinZone,
    RowAxis, SUBPX_PER_PX, SubPx, ViewRank,
};

use crate::{
    ScrollAnchor, Table, TableWindow, VisibleColumn, VisibleRow, WindowRequest, finite,
    source::RowSource,
};

pub(crate) fn px(value: u64) -> f64 {
    SubPx(value).to_logical_f64()
}

pub(crate) fn local_px(value: i64) -> f64 {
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
    /// Borrows the last assembled window, if one has been projected into this storage.
    pub fn current(&self) -> Option<&TableWindow> {
        self.window.as_ref()
    }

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
        let (left, right) = frame.center_clip_subpx();
        let center_clip = local_px(left)..local_px(right);
        let center_content = columns.center_content();
        let rtl = table.direction.is_rtl();
        let center_content_offset = if left == right {
            0.0
        } else {
            let leading = frame
                .content_point_subpx(if rtl { right - 1 } else { left }, 0)
                .0;
            if rtl {
                // Gridloom measures from the leading edge. Marquees use physical content pixels.
                center_content.end
                    - (leading.to_logical_f64() - center_content.start)
                    - center_clip.end
            } else {
                leading.to_logical_f64() - center_clip.start
            }
        };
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
        self.update_columns(&mut visible_columns);
        table.update_headers(&mut header_groups);
        TableWindow {
            rows,
            columns: visible_columns,
            header_groups,
            viewport,
            content_size,
            scroll,
            scroll_delta: std::array::from_fn(|axis| scroll[axis] - requested[axis]),
            center_clip,
            center_content,
            center_content_offset,
            direction: table.direction,
            sticky_groups,
            sticky_inset,
            measurement_revision: table.measurement_revision(),
            row_count: table.projected_rows.len(),
            column_count: columns.solved.cols.len(),
        }
    }

    fn update_columns(&self, out: &mut Vec<VisibleColumn>) {
        let columns = self.table.column_view();
        let frame = &self.frame;
        let [left, _, right] = columns.ranges();
        let center = frame.columns_in_pane(PinZone::Center);
        let projected = frame.columns_in_visual_order();
        let visible_column = |band: &ColBand| {
            columns.visible_column(
                band.display_col as usize,
                local_px(band.local_x0),
                band.clip_x0 < band.clip_x1,
            )
        };
        out.clear();
        if projected.len() == left.len() + center.len() + right.len() {
            out.extend(projected.map(visible_column));
            if self.table.direction.is_rtl() {
                out[left.len()..left.len() + center.len()].reverse();
            }
        } else {
            // Fret keeps every pinned column resident, even outside the projected pane.
            let pinned = |index: usize| {
                frame.column_by_visual_index(index as u32).map_or_else(
                    || {
                        let span = columns.local_span(
                            index,
                            self.viewport[0],
                            frame.scroll.0,
                            frame.direction,
                        );
                        columns.visible_column(index, span.start, false)
                    },
                    visible_column,
                )
            };
            out.extend(
                left.map(pinned)
                    .chain(center.iter().map(visible_column))
                    .chain(right.map(pinned)),
            );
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
    /// Borrows the projected record or group header.
    pub fn row(self) -> &'a crate::TableRow {
        self.row
    }
    /// Returns the zero-based position in the full projected body.
    pub fn index(self) -> usize {
        self.index
    }
    /// Returns the top edge relative to the body viewport.
    pub fn y(self) -> f64 {
        self.y
    }
    /// Returns the resolved height in logical pixels.
    pub fn height(self) -> f64 {
        self.height
    }
    /// Whether this band is held at the top during scrolling.
    pub fn sticky(self) -> bool {
        self.sticky
    }
    /// Whether the band intersects the visible body after clipping.
    pub fn visible(self) -> bool {
        self.visible
    }
}

impl<'a> TableProjection<'a> {
    /// Iterate in display order, including pins and overscan, without copying row identities.
    pub fn rows(&self) -> impl Iterator<Item = VisibleRowRef<'a>> + '_ {
        self.frame.display_rows().map(|(band, sticky)| {
            let index = band.rank.0 as usize;
            VisibleRowRef {
                row: &self.table.projected_rows[index],
                index,
                y: local_px(band.local_y0),
                height: local_px(band.local_y1 - band.local_y0),
                sticky,
                visible: sticky || band.clip_y0 < band.clip_y1,
            }
        })
    }

    fn update_rows(&self, rows: &mut Vec<VisibleRow>) {
        let capacity = self.frame.rows.len() + self.frame.sticky.len();
        rows.reserve_exact(capacity.saturating_sub(rows.len()));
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
        } in self.rows()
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
            .engine
            .scroll_offset_for_rank(
                ViewRank(index as u64),
                intra,
                height,
                u8::from(request.sticky_groups),
            )?
            .to_logical_f64();
        Some(self.window_at(request))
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
            let source = RowSource::new(&self.raw, &self.fields, &self.filters);
            if let (false, false, Ok(dx)) = (
                explicit_y,
                follow_tail,
                i64::try_from(i128::from(x.0) - i128::from(current.scroll_x.0)),
            ) {
                self.engine.scroll_by_with_source(&source, dx, 0)
            } else {
                self.engine.scroll_to_with_source(&source, x, y, mode)
            }
            .expect("validated table source");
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
        self.flush_grid_effects();
        self.engine
            .project_logical_headers_into(true, &mut self.logical_headers);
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
        let (height, _) = normalize_viewport_extent(viewport);
        if height == 0 {
            return None;
        }
        self.engine
            .reveal_row_scroll_offset(
                ViewRank(index as u64),
                subpx(scroll),
                height,
                u8::from(sticky),
            )
            .map(SubPx::to_logical_f64)
    }
}
