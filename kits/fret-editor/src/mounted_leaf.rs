//! Cross-block geometry for leaves mounted in a host tree.
use fret_core::UiValue;
use std::{cmp::Ordering, fmt};
/// Stable host identity, independent of document order and mounted node IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EditorLeafKey(u64);

impl EditorLeafKey {
    /// Wraps a host key.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the host key.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// Type of content under a caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditorLeafKind {
    /// Plain or styled text.
    #[default]
    Text,
    /// A single atomic host object.
    InlineObject,
}

/// Visual side of an ambiguous insertion point.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditorAffinity {
    /// Attach to the preceding grapheme, before a soft wrap.
    Upstream,
    /// Attach to the following grapheme, after a soft wrap.
    #[default]
    Downstream,
}

/// A logical document position. Text offsets count UTF-8 bytes.
/// Object offsets are zero before the object and one after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorPosition {
    leaf: EditorLeafKey,
    offset: usize,
    affinity: EditorAffinity,
}

impl EditorPosition {
    /// Constructs a position. Geometry queries validate its key and boundary.
    pub const fn new(leaf: EditorLeafKey, offset: usize, affinity: EditorAffinity) -> Self {
        Self {
            leaf,
            offset,
            affinity,
        }
    }

    /// Host identity of the containing leaf.
    pub const fn leaf(self) -> EditorLeafKey {
        self.leaf
    }

    /// Logical offset within the leaf.
    pub const fn offset(self) -> usize {
        self.offset
    }

    /// Preferred side of a visual boundary.
    pub const fn affinity(self) -> EditorAffinity {
        self.affinity
    }

    /// Encodes the position as [leaf key, UTF-8 byte offset, affinity].
    ///
    /// Affinity uses the stable binding ordinals 0 for Upstream and 1 for Downstream.
    pub fn to_ui_value(self) -> UiValue {
        UiValue::List(
            [
                UiValue::U64(self.leaf.raw()),
                UiValue::U64(self.offset as u64),
                UiValue::U64(affinity_ordinal(self.affinity)),
            ]
            .into(),
        )
    }

    /// Decodes a value produced by to_ui_value.
    pub fn from_ui_value(value: &UiValue) -> Option<Self> {
        let UiValue::List(fields) = value else {
            return None;
        };
        let [
            UiValue::U64(leaf),
            UiValue::U64(offset),
            UiValue::U64(affinity),
        ] = fields.as_ref()
        else {
            return None;
        };
        Some(Self::new(
            EditorLeafKey::new(*leaf),
            usize::try_from(*offset).ok()?,
            affinity_from_ordinal(*affinity)?,
        ))
    }

    /// Compares validated positions in mounted document order, ignoring affinity.
    pub fn compare(
        self,
        other: Self,
        layout: &MountedLeafGeometry,
    ) -> Result<Ordering, EditorError> {
        Ok(layout.index(self)?.cmp(&layout.index(other)?))
    }
}

/// Directed selection from a fixed anchor to a moving focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorRange {
    anchor: EditorPosition,
    focus: EditorPosition,
}

impl EditorRange {
    /// Preserves both endpoints and their affinities.
    pub const fn new(anchor: EditorPosition, focus: EditorPosition) -> Self {
        Self { anchor, focus }
    }

    /// Fixed end of the selection.
    pub const fn anchor(self) -> EditorPosition {
        self.anchor
    }

    /// Active end of the selection.
    pub const fn focus(self) -> EditorPosition {
        self.focus
    }

    /// Encodes the directed range as [anchor, focus].
    pub fn to_ui_value(self) -> UiValue {
        UiValue::List([self.anchor.to_ui_value(), self.focus.to_ui_value()].into())
    }

    /// Decodes a value produced by to_ui_value.
    pub fn from_ui_value(value: &UiValue) -> Option<Self> {
        let UiValue::List(fields) = value else {
            return None;
        };
        let [anchor, focus] = fields.as_ref() else {
            return None;
        };
        Some(Self::new(
            EditorPosition::from_ui_value(anchor)?,
            EditorPosition::from_ui_value(focus)?,
        ))
    }

    /// Whether both endpoints identify the same logical position.
    pub fn is_collapsed(self) -> bool {
        self.anchor.leaf == self.focus.leaf && self.anchor.offset == self.focus.offset
    }

    /// Whether the focus precedes the anchor in the mounted sequence.
    pub fn is_backward(self, layout: &MountedLeafGeometry) -> Result<bool, EditorError> {
        Ok(self.anchor.compare(self.focus, layout)?.is_gt())
    }

    /// Validates both endpoints and returns them in document order.
    pub fn ordered(
        self,
        layout: &MountedLeafGeometry,
    ) -> Result<(EditorPosition, EditorPosition), EditorError> {
        if self.is_backward(layout)? {
            Ok((self.focus, self.anchor))
        } else {
            Ok((self.anchor, self.focus))
        }
    }
}

const fn affinity_ordinal(affinity: EditorAffinity) -> u64 {
    match affinity {
        EditorAffinity::Upstream => 0,
        EditorAffinity::Downstream => 1,
    }
}

const fn affinity_from_ordinal(ordinal: u64) -> Option<EditorAffinity> {
    match ordinal {
        0 => Some(EditorAffinity::Upstream),
        1 => Some(EditorAffinity::Downstream),
        _ => None,
    }
}

/// Host generation for a document and its layout, including placement and scale.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EditorLayoutRevision(u64);

impl EditorLayoutRevision {
    /// Wraps a monotonically increasing generation for one editor.
    pub const fn new(raw: u64) -> Self {
        Self(raw)
    }

    /// Returns the original generation.
    pub const fn raw(self) -> u64 {
        self.0
    }
}

/// A revision-stamped result of a pointer query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorHit {
    position: EditorPosition,
    leaf_kind: EditorLeafKind,
    line_index: usize,
    is_inside: bool,
    revision: EditorLayoutRevision,
}

impl EditorHit {
    /// Nearest legal insertion point.
    pub const fn position(self) -> EditorPosition {
        self.position
    }

    /// Kind of the resolved leaf.
    pub const fn leaf_kind(self) -> EditorLeafKind {
        self.leaf_kind
    }

    /// Zero-based visual line.
    pub const fn line_index(self) -> usize {
        self.line_index
    }

    /// Whether the point fell inside a shaped text cell or object bounds.
    pub const fn is_inside(self) -> bool {
        self.is_inside
    }

    /// Generation to validate before applying a deferred hit.
    pub const fn revision(self) -> EditorLayoutRevision {
        self.revision
    }
}

/// A visual insertion point with enough information to distinguish coincident leaf edges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorDisplayPoint {
    line: usize,
    column: usize,
    offset: usize,
    affinity: EditorAffinity,
    revision: EditorLayoutRevision,
}

impl EditorDisplayPoint {
    /// Constructs a point from display coordinates. The inverse mapping checks all fields.
    pub const fn new(
        line: usize,
        column: usize,
        offset: usize,
        affinity: EditorAffinity,
        revision: EditorLayoutRevision,
    ) -> Self {
        Self {
            line,
            column,
            offset,
            affinity,
            revision,
        }
    }

    /// Zero-based visual line in document order.
    pub const fn line(self) -> usize {
        self.line
    }

    /// Grapheme count from the start of this visual line in logical order.
    pub const fn column(self) -> usize {
        self.column
    }

    /// Global caret-stop ordinal. Adjacent leaves each retain their own edge.
    pub const fn offset(self) -> usize {
        self.offset
    }

    /// Side of the insertion point used to place the caret.
    pub const fn affinity(self) -> EditorAffinity {
        self.affinity
    }

    /// Generation of the visual coordinates.
    pub const fn revision(self) -> EditorLayoutRevision {
        self.revision
    }
}

/// Directed display selection. Both endpoints must belong to the queried snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EditorDisplayRange {
    anchor: EditorDisplayPoint,
    focus: EditorDisplayPoint,
}

impl EditorDisplayRange {
    /// Pairs two display points without reordering them.
    pub const fn new(anchor: EditorDisplayPoint, focus: EditorDisplayPoint) -> Self {
        Self { anchor, focus }
    }

    /// Fixed display point.
    pub const fn anchor(self) -> EditorDisplayPoint {
        self.anchor
    }

    /// Active display point.
    pub const fn focus(self) -> EditorDisplayPoint {
        self.focus
    }
}

/// Invalid input to a layout build or geometry query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum EditorError {
    /// A query used another generation or a replacement failed to advance it.
    #[non_exhaustive]
    StaleRevision {
        /// Installed generation.
        current: EditorLayoutRevision,
        /// Supplied generation.
        supplied: EditorLayoutRevision,
    },
    /// The key is already mounted.
    DuplicateLeaf(EditorLeafKey),
    /// No leaf has this key in the snapshot.
    UnknownLeaf(EditorLeafKey),
    /// A node has no public text layout or an object has invalid bounds.
    InvalidGeometry(EditorLeafKey),
    /// The supplied byte or UTF-16 offset is outside the leaf or splits a grapheme.
    InvalidOffset(EditorLeafKey, usize),
    /// Display coordinates disagree with the indexed caret stop.
    #[default]
    InvalidDisplayPoint,
}

impl fmt::Display for EditorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StaleRevision { current, supplied } => write!(
                f,
                "layout generation {} conflicts with {}",
                supplied.raw(),
                current.raw()
            ),
            Self::DuplicateLeaf(key) => write!(f, "duplicate leaf {}", key.raw()),
            Self::UnknownLeaf(key) => write!(f, "unknown leaf {}", key.raw()),
            Self::InvalidGeometry(key) => write!(f, "invalid geometry for leaf {}", key.raw()),
            Self::InvalidOffset(key, offset) => {
                write!(f, "invalid offset {offset} in leaf {}", key.raw())
            }
            Self::InvalidDisplayPoint => f.write_str("inconsistent display coordinates"),
        }
    }
}

impl std::error::Error for EditorError {}
use std::collections::HashMap;

use fret_core::{
    Direction, NodeId, UiTree,
    text::{CaretPlacement, TextLayoutCache},
};
use fret_render::Rect;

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
    left: f32,
    right: f32,
    baseline: f32,
    top: f32,
    bottom: f32,
    first: usize,
    last: usize,
    first_column: usize,
}

fn valid_bounds(rect: Rect) -> bool {
    let right = rect.x + rect.width;
    let bottom = rect.y + rect.height;
    right.is_finite()
        && bottom.is_finite()
        && right > rect.x
        && bottom > rect.y
        && rect.x.is_finite()
        && rect.y.is_finite()
}

impl Line {
    fn shares_row(&self, bounds: Rect, baseline: f32) -> bool {
        let bottom = bounds.y + bounds.height;
        let disjoint = bounds.x >= self.right || bounds.x + bounds.width <= self.left;
        let contained = (self.top <= bounds.y && bottom <= self.bottom)
            || (bounds.y <= self.top && self.bottom <= bottom);
        let aligned = self.baseline == baseline || self.top == bounds.y;
        bounds.y < self.bottom
            && self.top < bottom
            && (aligned
                || disjoint
                    && (contained
                        || (self.top..self.bottom).contains(&baseline)
                            && (bounds.y..bottom).contains(&self.baseline)))
    }
}

/// Collects text nodes and atomic boxes from one completed host layout.
/// Append leaves in logical document order.
#[derive(Debug, Clone, PartialEq)]
pub struct MountedLeafGeometryBuilder {
    layout: MountedLeafGeometry,
}

impl MountedLeafGeometryBuilder {
    /// Starts a snapshot for one host generation.
    pub fn new(revision: EditorLayoutRevision) -> Self {
        Self {
            layout: MountedLeafGeometry {
                revision,
                indices: HashMap::new(),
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
        let line_count = self.layout.lines.len();
        let previous = self.layout.lines.last().cloned();
        let mut recent_lines = [None; 2];
        let mut valid = true;
        let visited = cache.visit_grapheme_carets(tree, node, |byte, utf16, up, down| {
            if !valid || !valid_bounds(up.caret()) || !valid_bounds(down.caret()) {
                valid = false;
                return;
            }
            let upstream = self.text_placement(up, &mut recent_lines);
            let downstream = self.text_placement(down, &mut recent_lines);
            self.layout.stops.push(Stop {
                leaf: self.layout.leaves.len(),
                byte,
                utf16,
                upstream,
                downstream,
            });
        });
        if visited.is_none() || !valid || self.layout.stops.len() == first {
            self.layout.stops.truncate(first);
            self.layout.lines.truncate(line_count);
            if let Some(previous) = previous {
                self.layout.lines[line_count - 1] = previous;
            }
            return Err(EditorError::InvalidGeometry(key));
        }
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
        if !valid_bounds(bounds) || !(0.0..=height).contains(&baseline) {
            return Err(EditorError::InvalidGeometry(key));
        }
        let edges = if direction.is_rtl() {
            [x + width, x]
        } else {
            [x, x + width]
        };
        let line = self.start_line(bounds, y + baseline, true);
        self.layout.lines[line].last = first + 1;
        for (byte, edge) in edges.into_iter().enumerate() {
            let placement = Placement {
                rect: Rect::new(edge, y, 1.0, height),
                line,
            };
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

    fn text_placement(
        &mut self,
        stop: CaretPlacement,
        recent_lines: &mut [Option<(usize, usize)>; 2],
    ) -> Placement {
        // Several collapsed spaces can map to the same soft wrap, revisiting
        // its upstream line after the downstream line has already started.
        let local = stop.line_index();
        let line = match recent_lines.iter().flatten().find(|(id, _)| *id == local) {
            Some(&(_, index)) => index,
            None => {
                let index =
                    self.start_line(stop.bounds(), stop.baseline(), recent_lines[0].is_none());
                *recent_lines = [Some((local, index)), recent_lines[0]];
                index
            }
        };
        self.layout.lines[line].last = self.layout.stops.len();
        Placement {
            rect: stop.caret(),
            line,
        }
    }

    fn start_line(&mut self, bounds: Rect, baseline: f32, may_join: bool) -> usize {
        let index = self.layout.stops.len();
        let lines = &mut self.layout.lines;
        let right = bounds.x + bounds.width;
        let bottom = bounds.y + bounds.height;
        if may_join
            && let Some(line) = lines.last_mut()
            && line.shares_row(bounds, baseline)
        {
            line.left = line.left.min(bounds.x);
            line.right = line.right.max(right);
            line.top = line.top.min(bounds.y);
            line.bottom = line.bottom.max(bottom);
        } else {
            lines.push(Line {
                left: bounds.x,
                right,
                baseline,
                top: bounds.y,
                bottom,
                first: index,
                last: index,
                // Each leaf adds one extra stop at its start.
                first_column: index - self.layout.leaves.len(),
            });
        }
        lines.len() - 1
    }

    /// Resets the builder for another generation, retaining reusable storage.
    pub fn clear(&mut self, revision: EditorLayoutRevision) {
        self.layout.revision = revision;
        self.layout.indices.clear();
        self.layout.leaves.clear();
        self.layout.stops.clear();
        self.layout.lines.clear();
    }

    /// Publishes the initial layout. Use [`MountedLeafGeometry::replace`] for later generations.
    pub fn build(self) -> MountedLeafGeometry {
        self.layout
    }
}

/// Read-only geometry for one generation. All lines and stops share its revision.
/// Building captures geometry only. Queries borrow it and use caller-owned output.
#[derive(Debug, Clone, PartialEq)]
pub struct MountedLeafGeometry {
    revision: EditorLayoutRevision,
    indices: HashMap<EditorLeafKey, usize>,
    leaves: Vec<Leaf>,
    stops: Vec<Stop>,
    lines: Vec<Line>,
}

// Compare edges directly outside their span. At extreme query coordinates,
// subtracting even in f64 can round the two distances to the same number.
fn compare_distance(target: f32, a: f32, b: f32) -> std::cmp::Ordering {
    if target >= a.max(b) {
        b.total_cmp(&a)
    } else if target <= a.min(b) {
        a.total_cmp(&b)
    } else {
        let distance = |v| (f64::from(target) - f64::from(v)).abs();
        distance(a).total_cmp(&distance(b))
    }
}

fn retained(len: usize, capacity: usize) -> usize {
    if capacity > 64 && len.saturating_mul(4) < capacity {
        (len * 2).max(64)
    } else {
        capacity
    }
}

impl MountedLeafGeometry {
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
    pub fn replace(&mut self, next: MountedLeafGeometryBuilder) -> Result<(), EditorError> {
        self.check_newer(next.layout.revision)?;
        *self = next.build();
        Ok(())
    }

    /// Installs a newer snapshot and returns the old buffers to the builder.
    /// Call [`MountedLeafGeometryBuilder::clear`] to set the next build revision.
    pub fn replace_reusing(
        &mut self,
        next: &mut MountedLeafGeometryBuilder,
    ) -> Result<(), EditorError> {
        self.check_newer(next.layout.revision)?;
        std::mem::swap(self, &mut next.layout);
        next.clear(self.revision);
        // Reclaim an oversized spare based on the newly installed document.
        let spare = &mut next.layout;
        spare
            .leaves
            .shrink_to(retained(self.leaves.len(), spare.leaves.capacity()));
        spare
            .stops
            .shrink_to(retained(self.stops.len(), spare.stops.capacity()));
        spare
            .lines
            .shrink_to(retained(self.lines.len(), spare.lines.capacity()));
        spare
            .indices
            .shrink_to(retained(self.indices.len(), spare.indices.capacity()));
        Ok(())
    }

    fn check_newer(&self, supplied: EditorLayoutRevision) -> Result<(), EditorError> {
        if supplied <= self.revision {
            return Err(EditorError::StaleRevision {
                current: self.revision,
                supplied,
            });
        }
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
        let mut previous = None;
        let mut right: f32 = 0.0;
        for index in anchor.min(focus)..anchor.max(focus) {
            let Some(cell) = self.cell(index) else {
                continue;
            };
            let start = self.stops[index];
            let a = start.downstream;
            let b = self.stops[index + 1].upstream;
            // Compare the original shared edges. Reconstructing the far
            // edge from a rounded width can leave a one-ulp gap.
            let end = a.rect.x.max(b.rect.x);
            if previous == Some((start.leaf, a))
                && let Some(last) = out.last_mut()
                && last.y == cell.y
                && last.height == cell.height
            {
                last.x = last.x.min(cell.x);
                right = right.max(end);
                last.width = right - last.x;
            } else {
                out.push(cell);
                right = end;
            }
            previous = Some((start.leaf, b));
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

    fn hit_cell(&self, index: usize, x: f32, y: f32) -> Option<(f64, usize, EditorAffinity)> {
        let cell = self.cell(index)?;
        let start = self.stops[index].downstream.rect.x;
        let end = self.stops[index + 1].upstream.rect.x;
        if !(start.min(end)..start.max(end)).contains(&x)
            || !(cell.y..cell.y + cell.height).contains(&y)
        {
            return None;
        }
        let distance = (f64::from(y) - f64::from(cell.y) - f64::from(cell.height) * 0.5).abs();
        let midpoint = (f64::from(start) + f64::from(end)) * 0.5;
        Some(if (f64::from(x) >= midpoint) != (start > end) {
            (distance, index + 1, EditorAffinity::Upstream)
        } else {
            (distance, index, EditorAffinity::Downstream)
        })
    }

    /// Clamps finite points to the nearest line and caret. Empty layouts and
    /// non-finite points have no hit.
    pub fn hit_test(&self, [x, y]: [f32; 2]) -> Option<EditorHit> {
        if self.lines.is_empty() || !x.is_finite() || !y.is_finite() {
            return None;
        }
        // The host registers leaves in document order. Overlapping rows
        // and out-of-order y positions are both valid.
        let nearest_y = self
            .lines
            .iter()
            .map(|line| y.clamp(line.top, line.bottom))
            .min_by(|a, b| compare_distance(y, *a, *b))?;
        let mut nearest = None;
        let mut edge = None;
        let mut inside = None;
        let mut best_center = f64::INFINITY;
        for (line_index, line) in self.lines.iter().enumerate() {
            if !compare_distance(y, y.clamp(line.top, line.bottom), nearest_y).is_eq() {
                continue;
            }
            for index in line.first..=line.last {
                let stop = self.stops[index];
                if stop.downstream.line == line_index
                    && let Some((distance, offset, affinity)) = self.hit_cell(index, x, y)
                    && distance < best_center
                {
                    inside = Some((offset, affinity, line_index));
                    best_center = distance;
                }
                if inside.is_some() {
                    continue;
                }
                for affinity in [EditorAffinity::Downstream, EditorAffinity::Upstream] {
                    let placement = stop.placement(affinity);
                    let px = placement.rect.x;
                    if placement.line == line_index
                        && edge.is_none_or(|old| compare_distance(x, px, old).is_lt())
                    {
                        edge = Some(px);
                        nearest = Some((index, affinity, line_index));
                    }
                }
            }
        }
        let (index, affinity, line_index) = inside.or(nearest)?;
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
            is_inside: inside.is_some(),
            revision: self.revision,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_merges_shared_edges_even_when_the_width_rounds_down() {
        let key = EditorLeafKey::new(1);
        let mut builder = MountedLeafGeometryBuilder::new(EditorLayoutRevision::new(1));
        for (byte, x) in [0.3, 1.4, 2.5].into_iter().enumerate() {
            let placement = Placement {
                rect: Rect::new(x, 0., 1., 12.),
                line: 0,
            };
            builder.layout.stops.push(Stop {
                leaf: 0,
                byte,
                utf16: byte,
                upstream: placement,
                downstream: placement,
            });
        }
        builder.finish_leaf(key, 0, None);
        let layout = builder.build();
        let first = layout.cell(0).unwrap();
        assert!(first.x + first.width < layout.cell(1).unwrap().x);
        let pos = |byte| EditorPosition::new(key, byte, EditorAffinity::Downstream);
        let mut rects = Vec::new();
        layout
            .selection_rects(&EditorRange::new(pos(0), pos(2)), &mut rects)
            .unwrap();
        assert_eq!(rects, [Rect::new(0.3, 0., 2.2, 12.)]);
    }

    #[test]
    fn a_smaller_snapshot_reclaims_oversized_spare_storage() {
        let build = |count, revision| {
            let mut builder = MountedLeafGeometryBuilder::new(EditorLayoutRevision::new(revision));
            for index in 0..count {
                let bounds = Rect::new(0., index as f32 * 20., 10., 18.);
                builder
                    .push_inline(EditorLeafKey::new(index), bounds, 12., Direction::Ltr)
                    .unwrap();
            }
            builder
        };
        let mut layout = build(4096, 1).build();
        let mut small = build(4, 2);
        layout.replace_reusing(&mut small).unwrap();
        assert_eq!(layout.lines.len(), 4);
        let spare = small.layout;
        assert!(
            spare.stops.is_empty()
                && spare.lines.is_empty()
                && spare.leaves.is_empty()
                && spare.indices.is_empty()
        );
        assert!(spare.stops.capacity() <= 64);
        assert!(spare.lines.capacity() <= 64);
        assert!(spare.leaves.capacity() <= 64);
        // Hash tables round their requested capacity to a bucket count.
        assert!(spare.indices.capacity() <= 128);
    }
}
