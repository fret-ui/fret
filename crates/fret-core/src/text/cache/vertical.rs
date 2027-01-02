//! Display-only column layout. Parley supplies shaped clusters, font fallback
//! and mandatory breaks. All retained positions below use logical pixels.
use super::*;
use crate::text::TextOrientation;
use fret_render::{Affine2d, Color};
use skrifa::{GlyphId, raw::TableProvider};

#[derive(Debug, Default)]
pub(super) struct Columns {
    pub size: [f32; 2],
    pub full_size: [f32; 2],
    visible_columns: usize,
    heights: Vec<f32>,
    widths: Vec<f32>,
    centers: Vec<f32>,
    cells: Vec<Cell>,
}

#[derive(Debug)]
struct Cell {
    column: usize,
    rect: Rect,
    source: Range<usize>,
    glyphs: Range<usize>,
    slot: Option<usize>,
    sideways: bool,
    paint: run_paint::SpanPaint,
}

impl Columns {
    pub fn bytes(&self) -> usize {
        size_of::<Self>()
            + self.heights.capacity() * size_of::<f32>()
            + self.widths.capacity() * size_of::<f32>()
            + self.centers.capacity() * size_of::<f32>()
            + self.cells.capacity() * size_of::<Cell>()
    }

    pub fn measured(&self) -> MeasuredText {
        MeasuredText {
            lines: self.visible_columns,
            size: self.size.into(),
            first_line: None,
        }
    }

    pub fn full_lines(&self) -> usize {
        self.heights.len()
    }

    fn allocate(&mut self, width: f32, height: f32, limit: f32, stride: f32) -> (usize, f32) {
        let y = self.heights.last().copied().unwrap_or_default();
        if y > 0.0 && y + height > limit + LAYOUT_WIDTH_FLOAT_TOLERANCE {
            self.heights.push(0.0);
            self.widths.push(stride);
        }
        let column = self.heights.len() - 1;
        let cell_y = self.heights[column];
        self.heights[column] += height;
        self.widths[column] = self.widths[column].max(width);
        (column, cell_y)
    }

    pub fn boxes<'a>(
        &'a self,
        rich: &'a RichText,
        reveal: Option<usize>,
    ) -> impl Iterator<Item = (u64, Rect)> + 'a {
        self.cells.iter().filter_map(move |cell| {
            let slot = rich.inline_boxes.get(cell.slot?)?;
            reveal
                .is_none_or(|end| slot.index < end)
                .then_some((slot.id, cell.rect))
        })
    }

    pub fn link_at(
        &self,
        rich: &RichText,
        [x, y]: [f32; 2],
        offset: [f32; 2],
        reveal: Option<usize>,
    ) -> Option<RichSpanHit> {
        let cell = self.cells.iter().find(|cell| {
            !cell.glyphs.is_empty()
                && !cell.source.is_empty()
                && reveal.is_none_or(|end| cell.source.end <= end)
                && x >= cell.rect.x
                && x < cell.rect.x + cell.rect.width
                && y >= cell.rect.y
                && y < cell.rect.y + cell.rect.height
        })?;
        let byte = cell.source.start;
        rich.spans.iter().rev().find_map(|span| {
            let link_id = span.link_id.as_ref()?;
            if !span.range.contains(&byte) || rich.text.get(span.range.clone()).is_none() {
                return None;
            }
            Some(RichSpanHit {
                span: RichSpan {
                    range: span.range.clone(),
                    link_id: link_id.clone(),
                },
                bounds: cell.rect.translated(offset),
            })
        })
    }

    pub fn paint(
        &self,
        out: &mut DrawList,
        entry: &CachedTextLayout,
        paint: &GlyphPaint<'_>,
        fill: Color,
        reveal: Option<usize>,
    ) {
        let decoration = paint.style.decoration;
        let thickness = decoration
            .thickness
            .filter(|t| t.is_finite() && *t > 0.0)
            .unwrap_or_else(|| (paint.style.font_size / 16.0).max(1.0));
        let offset = decoration.offset.filter(|o| o.is_finite()).unwrap_or(0.0);
        for cell in &self.cells {
            if cell.glyphs.is_empty() || reveal.is_some_and(|end| cell.source.end > end) {
                continue;
            }
            let rect = cell.rect.translated(paint.origin);
            if let Some(bg) = cell.paint.background {
                crate::text::paint_mark(out, rect, bg.modulate_alpha(paint.opacity));
            }
            let cell_fill = cell.paint.foreground.unwrap_or(fill);
            if cell.sideways {
                let x = rect.x + 0.5 * rect.width;
                let y = rect.y + 0.5 * rect.height;
                out.push_transform(
                    Affine2d::from_cols([0., 1.], [-1., 0.], [x + y, y - x]).matrix(),
                );
            }
            paint.paint(out, &entry.glyphs, cell.glyphs.clone(), cell_fill);
            if cell.sideways {
                out.push(DrawCmd::PopTransform);
            }
            let lines = decoration.line | cell.paint.lines;
            if !lines.is_empty() && rect.height > 0.0 {
                let color = cell
                    .paint
                    .decoration
                    .or(decoration.color)
                    .unwrap_or(cell_fill)
                    .modulate_alpha(paint.opacity);
                if color.a > 0.0 {
                    if lines.contains(TextDecorationLine::UNDERLINE) {
                        crate::text::paint_mark(
                            out,
                            Rect::new(
                                rect.x + rect.width - thickness + offset,
                                rect.y,
                                thickness,
                                rect.height,
                            ),
                            color,
                        );
                    }
                    if lines.contains(TextDecorationLine::LINE_THROUGH) {
                        crate::text::paint_mark(
                            out,
                            Rect::new(
                                rect.x + (rect.width - thickness) * 0.5,
                                rect.y,
                                thickness,
                                rect.height,
                            ),
                            color,
                        );
                    }
                    if lines.contains(TextDecorationLine::OVERLINE) {
                        crate::text::paint_mark(
                            out,
                            Rect::new(rect.x - offset, rect.y, thickness, rect.height),
                            color,
                        );
                    }
                }
            }
        }
    }
}

fn sideways(text: &str, orientation: TextOrientation) -> bool {
    orientation == TextOrientation::Mixed
        && !text.contains('\u{20e3}')
        && text.chars().next().is_some_and(|c| {
            c.is_ascii_digit()
                || (!matches!(c, '\u{ff01}'..='\u{ffef}')
                    && CodePointMapData::<Script>::new().get(c) == Script::Latin)
        })
}

pub(super) fn height_key(height: Option<f32>) -> WidthKey {
    height
        .filter(|h| h.is_finite())
        .map(|h| h.max(0.0).to_bits())
}

impl TextShaper {
    pub(super) fn columns(
        &mut self,
        entry: &mut CachedTextLayout,
        height: Option<f32>,
        modifier_unit: Option<TextModifierUnit>,
    ) -> MeasuredText {
        let key = height_key(height);
        let height = key.map(f32::from_bits);
        if entry.glyph_key == Some((key, false))
            && (modifier_unit.is_none() || entry.modifier_unit == modifier_unit)
            && let Some(columns) = &entry.columns
        {
            return columns.measured();
        }
        let scale = entry.scale();
        let em = entry.style().font_size;
        let stride = positive_or(
            match entry.style.line_height {
                LineHeight::Absolute(px) => px,
                LineHeight::FontSizeRelative(r) => em * r,
                LineHeight::MetricsRelative(r) => em * 1.2 * r,
            },
            em * 1.2,
        );
        let limit = height
            .filter(|_| entry.style().wraps())
            .unwrap_or(f32::INFINITY);
        let max_columns = entry
            .style
            .max_lines
            .map_or(usize::MAX, |n| n.get() as usize);
        let columns = entry.columns.get_or_insert_with(Default::default);
        columns.cells.clear();
        columns.heights.clear();
        columns.widths.clear();
        columns.centers.clear();
        entry.glyphs.clear();
        entry.runs.clear();
        entry.reveal_groups.clear();
        if !entry.paint_spans_valid {
            entry.paint_spans.rebuild(
                entry.rich.as_deref(),
                entry.map.as_deref(),
                entry.layout.text_len(),
            );
            entry.paint_spans_valid = true;
        }
        let display = entry
            .map
            .as_deref()
            .map_or(entry.text.as_str(), DisplayMap::text);
        for line in entry.layout.lines() {
            columns.heights.push(0.0);
            columns.widths.push(stride);
            let mut groups = visual_groups(line).filter(|g| !g.glyphs.is_empty());
            for item in line.items() {
                let glyph_run = match item {
                    PositionedLayoutItem::InlineBox(slot) => {
                        let width = positive_or(slot.width / scale, 0.0);
                        let height = positive_or(slot.height / scale, 0.0);
                        let (column, cell_y) = columns.allocate(width, height, limit, stride);
                        if column < max_columns {
                            columns.cells.push(Cell {
                                column,
                                rect: Rect::new(0., cell_y, width, height),
                                source: 0..0,
                                glyphs: 0..0,
                                slot: Some(slot.id as usize),
                                sideways: false,
                                paint: Default::default(),
                            });
                        }
                        continue;
                    }
                    PositionedLayoutItem::GlyphRun(run) => run,
                };
                let run = glyph_run.run();
                let font_id = self.intern(run);
                let size = run.font_size() / scale;
                let font_metrics = run.font_metrics();
                let run_ascent = font_metrics.ascent / scale;
                let run_descent = font_metrics.descent / scale;
                let sideways_cy = if run_ascent.is_finite()
                    && run_descent.is_finite()
                    && run_ascent + run_descent > 0.0
                {
                    (run_ascent - run_descent) * 0.5
                } else {
                    size * 0.3
                };
                let run_baseline = glyph_run.baseline();
                let face = FontRef::from_index(run.font().data.as_ref(), run.font().index).ok();
                let vmtx = face.as_ref().and_then(|face| face.vmtx().ok());
                let units = face
                    .as_ref()
                    .and_then(|face| face.head().ok())
                    .map(|head| f32::from(head.units_per_em()))
                    .unwrap_or_default();
                let coords = self
                    .instances
                    .get(font_id as usize)
                    .map(|font| skrifa_coords(&font.normalized_coords))
                    .unwrap_or_default();
                let metrics = face
                    .as_ref()
                    .map(|face| face.glyph_metrics(Size::new(size), LocationRef::new(&coords)));
                let mut glyphs = glyph_run.positioned_glyphs().peekable();
                while let Some(first) = glyphs.peek() {
                    let Some(group) = groups.next() else { break };
                    let text = display.get(group.text.clone()).unwrap_or_default();
                    if text.starts_with(['\n', '\r']) || text == "\u{2060}" {
                        glyphs.by_ref().take(group.glyphs.len()).for_each(drop);
                        continue;
                    }
                    let is_sideways = sideways(text, entry.style.text_orientation);
                    let id = GlyphId::new(first.id);
                    let advance = if is_sideways {
                        ((group.x.end - group.x.start) / scale).max(0.0)
                    } else {
                        vmtx.as_ref()
                            .and_then(|table| table.advance(id))
                            .map(|a| f32::from(a) * size / units)
                            .filter(|h| h.is_finite() && *h > 0.)
                            .unwrap_or(size)
                    };
                    let (column, cell_y) = columns.allocate(stride, advance, limit, stride);
                    if column >= max_columns {
                        glyphs.by_ref().take(group.glyphs.len()).for_each(drop);
                        continue;
                    }
                    let offset = if is_sideways {
                        [
                            -first.x - advance * 0.5 * scale,
                            -run_baseline + sideways_cy * scale,
                        ]
                    } else {
                        // Center the actual ink, including punctuation when no vertical substitute exists.
                        let (cx, cy) = metrics
                            .as_ref()
                            .and_then(|m| m.bounds(id))
                            .map_or((first.advance / scale * 0.5, size * 0.3), |b| {
                                ((b.x_min + b.x_max) * 0.5, (b.y_min + b.y_max) * 0.5)
                            });
                        [-first.x - cx * scale, -first.y + cy * scale]
                    };
                    let start = entry.glyphs.len();
                    entry
                        .glyphs
                        .extend(glyphs.by_ref().take(group.glyphs.len()).map(|g| {
                            positioned_glyph(
                                g,
                                font_id,
                                (run.font_size() * 16.).round() as u16,
                                offset,
                                scale,
                            )
                        }));
                    let source = entry.map.as_ref().map_or_else(
                        || group.text.clone(),
                        |map| map.source_byte(group.text.start)..map.source_end(group.text.end),
                    );
                    columns.cells.push(Cell {
                        column,
                        rect: Rect::new(0., cell_y, stride, advance),
                        source,
                        glyphs: start..entry.glyphs.len(),
                        slot: None,
                        sideways: is_sideways,
                        paint: entry.paint_spans.at(group.text.start),
                    });
                }
            }
        }
        let full_width: f32 = columns.widths.iter().sum();
        let full_tallest = columns.heights.iter().copied().fold(0.0, f32::max);
        columns.full_size = [full_width, full_tallest];
        let visible = columns.heights.len().min(max_columns);
        columns.visible_columns = visible;
        let width: f32 = columns.widths[..visible].iter().sum();
        let tallest = columns.heights[..visible]
            .iter()
            .copied()
            .fold(0.0, f32::max);
        columns.size = [width, tallest];
        let mut right = width;
        for &col_width in &columns.widths[..visible] {
            columns.centers.push(right - col_width * 0.5);
            right -= col_width;
        }
        let align = match entry.style.alignment {
            Alignment::Center => 0.5,
            Alignment::End | Alignment::Right => 1.,
            _ => 0.,
        };
        let units = ModifierUnits::new(modifier_unit, &entry.text, visible.max(1));
        for cell in &mut columns.cells {
            let x = columns.centers[cell.column];
            let col_width = columns.widths[cell.column];
            cell.rect.x = x - cell.rect.width * 0.5;
            cell.rect.y +=
                align * (height.unwrap_or(tallest) - columns.heights[cell.column]).max(0.);
            for glyph in &mut entry.glyphs[cell.glyphs.clone()] {
                glyph.x += x;
                glyph.y += cell.rect.y + cell.rect.height * 0.5;
            }
            if !cell.glyphs.is_empty() {
                entry.reveal_groups.push(RevealGroup {
                    glyphs: cell.glyphs.clone(),
                    source_start: cell.source.start,
                    source_end: cell.source.end,
                    line_index: cell.column,
                    x: x - col_width * 0.5..x + col_width * 0.5,
                    modifier_position: units.position(cell.source.start, cell.column),
                });
            }
        }
        entry.glyph_key = Some((key, false));
        entry.modifier_unit = modifier_unit;
        entry.has_reveal_groups = true;
        entry.line_width = Some(key);
        entry.line_x = [0., width];
        entry.run_revision = crate::tree::next_identity();
        columns.measured()
    }
}
