use std::collections::BTreeMap;

use fret_core::{Direction, NodeId, UiTree, text::TextLayoutCache};
use fret_render::Rect;

use super::{
    EditorAffinity, EditorDisplayPoint, EditorDisplayRange, EditorError, EditorHit,
    EditorLayoutRevision, EditorLeafKey, EditorLeafKind, EditorPosition, EditorRange,
};

#[derive(Debug, Clone, Copy, PartialEq)]
struct Placement {
    rect: Rect,
    line: usize,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Stop {
    leaf: usize,
    byte: usize,
    utf16: usize,
    upstream: Placement,
    downstream: Placement,
}

impl Stop {
    fn placement(self, affinity: EditorAffinity) -> Placement {
        match affinity {
            EditorAffinity::Upstream => self.upstream,
            EditorAffinity::Downstream => self.downstream,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Leaf {
    key: EditorLeafKey,
    first: usize,
    last: usize,
    object: Option<Rect>,
}

#[derive(Debug, Clone, PartialEq)]
struct Line {
    top: f32,
    bottom: f32,
    first: usize,
    last: usize,
    first_column: usize,
}

/// Collects text nodes and atomic boxes from one completed host layout.
/// Append leaves in logical order, with lines progressing down the page.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorGeometryBuilder {
    layout: EditorGeometry,
}

impl EditorGeometryBuilder {
    /// Starts a snapshot for one host generation.
    pub fn new(revision: EditorLayoutRevision) -> Self {
        Self {
            layout: EditorGeometry {
                revision,
                indices: BTreeMap::new(),
                leaves: Vec::new(),
                stops: Vec::new(),
                lines: Vec::new(),
            },
        }
    }

    /// Captures a mounted plain or rich text node in tree layout coordinates.
    /// Use separate leaves for objects that need independent host identities.
    pub fn push_text(
        &mut self,
        key: EditorLeafKey,
        tree: &UiTree,
        node: NodeId,
        cache: &mut TextLayoutCache,
    ) -> Result<(), EditorError> {
        let first = self.begin_leaf(key)?;
        tree.bounds(node).ok_or(EditorError::InvalidGeometry(key))?;
        cache
            .visit_grapheme_carets(tree, node, |byte, utf16, up, down| {
                let upstream = self.place(up, up.y + up.height * 0.5);
                let downstream = if up.y == down.y {
                    Placement {
                        rect: down,
                        line: upstream.line,
                    }
                } else {
                    self.place(down, down.y + down.height * 0.5)
                };
                self.layout.stops.push(Stop {
                    leaf: self.layout.leaves.len(),
                    byte,
                    utf16,
                    upstream,
                    downstream,
                });
            })
            .ok_or(EditorError::InvalidGeometry(key))?;
        self.finish_leaf(key, first, None);
        Ok(())
    }

    /// Adds an object using its tree-space bounds and baseline distance from
    /// the top edge. The baseline associates the box with a neighboring line.
    pub fn push_inline(
        &mut self,
        key: EditorLeafKey,
        bounds: Rect,
        baseline: f32,
        direction: Direction,
    ) -> Result<(), EditorError> {
        let first = self.begin_leaf(key)?;
        let Rect {
            x,
            y,
            width,
            height,
        } = bounds;
        if ![x, y, width, height, x + width, y + height]
            .into_iter()
            .all(f32::is_finite)
            || width <= 0.0
            || height <= 0.0
            || !(0.0..=height).contains(&baseline)
        {
            return Err(EditorError::InvalidGeometry(key));
        }
        let edges = if direction.is_rtl() {
            [x + width, x]
        } else {
            [x, x + width]
        };
        for (byte, edge) in edges.into_iter().enumerate() {
            let placement = self.place(Rect::new(edge, y, 1.0, height), y + baseline);
            self.layout.stops.push(Stop {
                leaf: self.layout.leaves.len(),
                byte,
                utf16: byte,
                upstream: placement,
                downstream: placement,
            });
        }
        self.finish_leaf(key, first, Some(bounds));
        Ok(())
    }

    fn begin_leaf(&self, key: EditorLeafKey) -> Result<usize, EditorError> {
        if self.layout.indices.contains_key(&key) {
            return Err(EditorError::DuplicateLeaf(key));
        }
        Ok(self.layout.stops.len())
    }

    fn finish_leaf(&mut self, key: EditorLeafKey, first: usize, object: Option<Rect>) {
        self.layout.indices.insert(key, self.layout.leaves.len());
        self.layout.leaves.push(Leaf {
            key,
            first,
            last: self.layout.stops.len() - 1,
            object,
        });
    }

    fn place(&mut self, rect: Rect, reference_y: f32) -> Placement {
        let index = self.layout.stops.len();
        let bottom = rect.y + rect.height;
        let lines = &mut self.layout.lines;
        if let Some(line) = lines.last_mut()
            && reference_y >= line.top
            && reference_y <= line.bottom
            && rect.y < line.bottom
            && bottom > line.top
        {
            line.top = line.top.min(rect.y);
            line.bottom = line.bottom.max(bottom);
            line.last = index;
        } else {
            lines.push(Line {
                top: rect.y,
                bottom,
                first: index,
                last: index,
                // Each leaf adds one extra stop at its start.
                first_column: index - self.layout.leaves.len(),
            });
        }
        Placement {
            rect,
            line: lines.len() - 1,
        }
    }

    /// Publishes the initial layout. Use [`EditorGeometry::replace`] for later generations.
    pub fn build(self) -> EditorGeometry {
        self.layout
    }
}

/// Read-only geometry for one generation. All lines and stops share its revision.
/// Building captures geometry only. Queries borrow it and use caller-owned output.
#[derive(Debug, Clone, PartialEq)]
pub struct EditorGeometry {
    revision: EditorLayoutRevision,
    indices: BTreeMap<EditorLeafKey, usize>,
    leaves: Vec<Leaf>,
    stops: Vec<Stop>,
    lines: Vec<Line>,
}

impl EditorGeometry {
    /// Generation of every cached line and caret in this snapshot.
    pub const fn revision(&self) -> EditorLayoutRevision {
        self.revision
    }

    /// Validates a deferred hit or host generation before using its positions.
    pub fn validate_revision(&self, supplied: EditorLayoutRevision) -> Result<(), EditorError> {
        if supplied != self.revision {
            return Err(EditorError::StaleRevision {
                current: self.revision,
                supplied,
            });
        }
        Ok(())
    }

    /// Installs a completed, strictly newer layout. A rejected update keeps the current snapshot.
    pub fn replace(&mut self, next: EditorGeometryBuilder) -> Result<(), EditorError> {
        let supplied = next.layout.revision;
        if supplied <= self.revision {
            return Err(EditorError::StaleRevision {
                current: self.revision,
                supplied,
            });
        }
        *self = next.build();
        Ok(())
    }

    fn leaf(&self, key: EditorLeafKey) -> Result<&Leaf, EditorError> {
        let index = self
            .indices
            .get(&key)
            .ok_or(EditorError::UnknownLeaf(key))?;
        Ok(&self.leaves[*index])
    }

    pub(super) fn index(&self, pos: EditorPosition) -> Result<usize, EditorError> {
        let leaf = self.leaf(pos.leaf)?;
        self.stops[leaf.first..=leaf.last]
            .binary_search_by_key(&pos.offset, |stop| stop.byte)
            .map(|local| leaf.first + local)
            .map_err(|_| EditorError::InvalidOffset(pos.leaf, pos.offset))
    }

    fn position(&self, index: usize, affinity: EditorAffinity) -> EditorPosition {
        let stop = self.stops[index];
        EditorPosition::new(self.leaves[stop.leaf].key, stop.byte, affinity)
    }

    /// Converts a leaf-local grapheme boundary to UTF-16 code units.
    pub fn utf8_to_utf16(&self, leaf: EditorLeafKey, byte: usize) -> Result<usize, EditorError> {
        let index = self.index(EditorPosition::new(leaf, byte, EditorAffinity::Downstream))?;
        Ok(self.stops[index].utf16)
    }

    /// Converts UTF-16 code units to a leaf-local UTF-8 grapheme boundary.
    pub fn utf16_to_utf8(&self, key: EditorLeafKey, units: usize) -> Result<usize, EditorError> {
        let leaf = self.leaf(key)?;
        let stops = &self.stops[leaf.first..=leaf.last];
        stops
            .binary_search_by_key(&units, |stop| stop.utf16)
            .map(|index| stops[index].byte)
            .map_err(|_| EditorError::InvalidOffset(key, units))
    }

    /// Moves one grapheme in logical order, crossing empty leaves and treating
    /// objects as one step. At a document edge the original position is retained.
    pub fn move_grapheme(
        &self,
        pos: EditorPosition,
        forward: bool,
    ) -> Result<EditorPosition, EditorError> {
        let mut index = self.index(pos)?;
        if forward {
            while index + 1 < self.stops.len() {
                index += 1;
                if self.stops[index].byte != 0 {
                    return Ok(self.position(index, EditorAffinity::Upstream));
                }
            }
        } else {
            while index > 0 {
                index -= 1;
                if self.stops[index].leaf == self.stops[index + 1].leaf {
                    return Ok(self.position(index, EditorAffinity::Downstream));
                }
            }
        }
        Ok(pos)
    }

    /// Returns the active caret in logical tree pixels.
    pub fn caret_rect(&self, pos: EditorPosition) -> Result<Rect, EditorError> {
        Ok(self.stops[self.index(pos)?].placement(pos.affinity).rect)
    }

    /// Validates any marked range and anchors the IME to the active visual caret.
    pub fn ime_anchor_rect(
        &self,
        marked: Option<&EditorRange>,
        active: EditorPosition,
    ) -> Result<Rect, EditorError> {
        if let Some(range) = marked {
            range.ordered(self)?;
        }
        self.caret_rect(active)
    }

    // A cell runs from the downstream edge of one boundary to the
    // upstream edge of the next. Leaf seams and hard breaks have no area.
    fn cell(&self, index: usize) -> Option<Rect> {
        let start = self.stops[index];
        let leaf = &self.leaves[start.leaf];
        if index == leaf.last {
            return None;
        }
        if let Some(bounds) = leaf.object {
            return Some(bounds);
        }
        let a = start.downstream;
        let b = self.stops[index + 1].upstream;
        if a.line != b.line || a.rect.x == b.rect.x {
            return None;
        }
        Some(Rect::new(
            a.rect.x.min(b.rect.x),
            a.rect.y,
            (a.rect.x - b.rect.x).abs(),
            a.rect.height,
        ))
    }

    /// Replaces the output with shaped fragments in document order. Adjacent
    /// cells on the same run coalesce and each selected object keeps its bounds.
    pub fn selection_rects(
        &self,
        range: &EditorRange,
        out: &mut Vec<Rect>,
    ) -> Result<(), EditorError> {
        let anchor = self.index(range.anchor)?;
        let focus = self.index(range.focus)?;
        out.clear();
        let mut previous_leaf = None;
        for index in anchor.min(focus)..anchor.max(focus) {
            let Some(cell) = self.cell(index) else {
                continue;
            };
            let leaf = self.stops[index].leaf;
            if previous_leaf == Some(leaf)
                && let Some(last) = out.last_mut()
                && last.y == cell.y
                && last.height == cell.height
                && cell.x <= last.x + last.width
                && cell.x + cell.width >= last.x
            {
                let left = last.x.min(cell.x);
                last.width = (last.x + last.width).max(cell.x + cell.width) - left;
                last.x = left;
            } else {
                out.push(cell);
            }
            previous_leaf = Some(leaf);
        }
        Ok(())
    }

    /// Writes composition fragments with the same selection and reuse rules.
    pub fn marked_rects(
        &self,
        range: &EditorRange,
        out: &mut Vec<Rect>,
    ) -> Result<(), EditorError> {
        self.selection_rects(range, out)
    }

    /// Projects a document position onto its preferred visual line.
    pub fn document_to_display(
        &self,
        pos: EditorPosition,
    ) -> Result<EditorDisplayPoint, EditorError> {
        let index = self.index(pos)?;
        Ok(self.display_point(index, pos.affinity))
    }

    fn display_point(&self, index: usize, affinity: EditorAffinity) -> EditorDisplayPoint {
        let stop = self.stops[index];
        let line = stop.placement(affinity).line;
        let column = index - stop.leaf - self.lines[line].first_column;
        EditorDisplayPoint::new(line, column, index, affinity, self.revision)
    }

    /// Resolves a visual point after checking its generation and coordinates.
    pub fn display_to_document(
        &self,
        point: EditorDisplayPoint,
    ) -> Result<EditorPosition, EditorError> {
        self.validate_revision(point.revision)?;
        if point.offset >= self.stops.len()
            || self.display_point(point.offset, point.affinity) != point
        {
            return Err(EditorError::InvalidDisplayPoint);
        }
        Ok(self.position(point.offset, point.affinity))
    }

    /// Projects both directed endpoints to the current display.
    pub fn range_to_display(&self, range: EditorRange) -> Result<EditorDisplayRange, EditorError> {
        Ok(EditorDisplayRange::new(
            self.document_to_display(range.anchor)?,
            self.document_to_display(range.focus)?,
        ))
    }

    /// Validates and resolves both directed display endpoints.
    pub fn range_to_document(&self, range: EditorDisplayRange) -> Result<EditorRange, EditorError> {
        Ok(EditorRange::new(
            self.display_to_document(range.anchor)?,
            self.display_to_document(range.focus)?,
        ))
    }

    /// Clamps finite points to the nearest line and caret. Empty layouts and
    /// non-finite points have no hit.
    pub fn hit_test(&self, [x, y]: [f32; 2]) -> Option<EditorHit> {
        if self.lines.is_empty() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        // A shared horizontal edge belongs to the line beginning there.
        let mut line_index = self.lines.partition_point(|line| line.bottom <= y);
        if line_index == self.lines.len()
            || (line_index > 0
                && y - self.lines[line_index - 1].bottom < self.lines[line_index].top - y)
        {
            line_index -= 1;
        }
        let line = &self.lines[line_index];
        let mut nearest = None;
        let mut distance = f32::INFINITY;
        let mut inside = false;
        for index in line.first..=line.last {
            let stop = self.stops[index];
            // Prefer the containing cell to a coincident edge in a different leaf.
            if stop.downstream.line == line_index
                && let Some(cell) = self.cell(index)
                && cell.contains(x, y)
                && x < cell.x + cell.width
            {
                let rtl = stop.downstream.rect.x > self.stops[index + 1].upstream.rect.x;
                let after = (x >= cell.x + cell.width * 0.5) != rtl;
                nearest = Some(if after {
                    (index + 1, EditorAffinity::Upstream)
                } else {
                    (index, EditorAffinity::Downstream)
                });
                inside = true;
                break;
            }
            for affinity in [EditorAffinity::Downstream, EditorAffinity::Upstream] {
                let placement = stop.placement(affinity);
                let dx = (x - placement.rect.x).abs();
                if placement.line == line_index && dx < distance {
                    distance = dx;
                    nearest = Some((index, affinity));
                }
            }
        }
        let (index, affinity) = nearest?;
        let position = self.position(index, affinity);
        let leaf_kind = if self.leaves[self.stops[index].leaf].object.is_some() {
            EditorLeafKind::InlineObject
        } else {
            EditorLeafKind::Text
        };
        Some(EditorHit {
            position,
            leaf_kind,
            line_index,
            is_inside: inside,
            revision: self.revision,
        })
    }
}
