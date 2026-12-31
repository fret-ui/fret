use super::*;
use unicode_segmentation::UnicodeSegmentation;

/// Object replacement character, reserved for attached inline objects.
pub const OBJECT: char = '\u{fffc}';
/// Replace unattached object characters with U+FFFD. Both encode to three bytes,
/// so every original UTF-8 offset maps to itself, including the end gap.
pub fn sanitize_paste(text: &str) -> (String, Vec<usize>) {
    (text.replace(OBJECT, "�"), (0..=text.len()).collect())
}
/// Inline host object with a stable application payload.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
#[non_exhaustive]
pub struct InlineObject {
    /// Host type key.
    pub kind: String,
    /// Opaque data.
    pub payload: Vec<u8>,
}
/// Rich text attributes in deterministic paint order.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MarkKind {
    /// Heavy weight.
    Bold,
    /// Italic face.
    Italic,
    /// Underline decoration.
    Underline,
    /// Strike decoration.
    Strike,
    /// Monospace face.
    Code,
    /// Foreground RGBA, applied by clipping.
    TextColor(u32),
    /// Background RGBA.
    Highlight(u32),
    /// Link destination.
    Link(String),
}
impl MarkKind {
    /// Stable family order independent of the payload.
    pub fn paint_priority(&self) -> u8 {
        match self {
            Self::Bold => 0,
            Self::Italic => 1,
            Self::Underline => 2,
            Self::Strike => 3,
            Self::Code => 4,
            Self::TextColor(_) => 5,
            Self::Highlight(_) => 6,
            Self::Link(_) => 7,
        }
    }
    /// Whether a shaping run must be invalidated.
    pub fn is_metric_affecting(&self) -> bool {
        matches!(self, Self::Bold | Self::Italic | Self::Code)
    }
}
/// A half-open run in UTF-8 bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(deny_unknown_fields)
)]
pub struct MarkSpan {
    pub(crate) range: Range<usize>,
    pub(crate) mark: MarkKind,
}
impl MarkSpan {
    /// Construct a run for validation against its block.
    pub fn new(range: Range<usize>, mark: MarkKind) -> Self {
        Self { range, mark }
    }
    /// Covered bytes.
    pub fn range(&self) -> &Range<usize> {
        &self.range
    }
    /// Applied attribute.
    pub fn mark(&self) -> &MarkKind {
        &self.mark
    }
}

/// Canonical, coalesced attribute runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AttributedSpans(Vec<MarkSpan>);
impl AttributedSpans {
    /// Runs ordered by start, paint priority, then end.
    pub fn spans(&self) -> &[MarkSpan] {
        &self.0
    }
    fn normalize(&mut self) {
        self.0
            .sort_by_key(|s| (s.mark.paint_priority(), s.range.start));
        let mut runs: Vec<MarkSpan> = Vec::new();
        for span in self.0.drain(..) {
            if let Some(prev) = runs.last_mut()
                && prev.mark == span.mark
                && prev.range.end >= span.range.start
            {
                prev.range.end = prev.range.end.max(span.range.end)
            } else {
                runs.push(span)
            }
        }
        runs.sort_by_key(|s| (s.range.start, s.mark.paint_priority(), s.range.end));
        self.0 = runs;
    }
    fn splice(&mut self, r: Range<usize>, insert: usize, family: Option<u8>) {
        let mut runs = Vec::new();
        for s in self.0.drain(..) {
            if family.is_some_and(|f| f != s.mark.paint_priority()) {
                runs.push(s);
                continue;
            }
            if s.range.start < r.start {
                runs.push(MarkSpan {
                    range: s.range.start..s.range.end.min(r.start),
                    mark: s.mark.clone(),
                })
            }
            if s.range.end > r.end {
                let shift = |p: usize| p - r.end + r.start + insert;
                runs.push(MarkSpan {
                    range: shift(s.range.start.max(r.end))..shift(s.range.end),
                    mark: s.mark,
                })
            }
        }
        self.0 = runs;
    }
    fn paint(&mut self, span: MarkSpan, add: bool) {
        self.splice(
            span.range.clone(),
            span.range.len(),
            Some(span.mark.paint_priority()),
        );
        if add {
            self.0.push(span)
        }
        self.normalize();
    }
}

type Gaps = SmallVec<[(usize, InlineObject); 2]>;
#[derive(Debug, Clone)]
enum Entries {
    Leaf(Gaps),
    Branch(Vec<Arc<GapPage>>),
}
#[derive(Debug, Clone)]
struct GapPage {
    subtree_byte_span: usize,
    entries: Entries,
}
impl GapPage {
    fn build(gaps: Gaps) -> Arc<Self> {
        let mut pages: Vec<_> = gaps
            .chunks(16)
            .map(|chunk| {
                Arc::new(Self {
                    subtree_byte_span: chunk.iter().map(|p| p.0).sum(),
                    entries: Entries::Leaf(chunk.iter().cloned().collect()),
                })
            })
            .collect();
        while pages.len() > 1 {
            pages = pages
                .chunks(16)
                .map(|chunk| {
                    Arc::new(Self {
                        subtree_byte_span: chunk.iter().map(|n| n.subtree_byte_span).sum(),
                        entries: Entries::Branch(chunk.to_vec()),
                    })
                })
                .collect()
        }
        pages.pop().unwrap()
    }
    // Find the first sentinel at or after start. Only its gap changes when
    // the replaced interval contains no sentinel.
    fn shift(&mut self, mut start: usize, removed: usize, inserted: usize) -> bool {
        if self.subtree_byte_span < start {
            return true;
        }
        let ok = match &mut self.entries {
            Entries::Leaf(g) => shift(g, start, removed, inserted),
            Entries::Branch(nodes) => {
                for n in nodes {
                    if n.subtree_byte_span >= start {
                        if !Arc::make_mut(n).shift(start, removed, inserted) {
                            return false;
                        }
                        break;
                    }
                    start -= n.subtree_byte_span;
                }
                true
            }
        };
        if ok {
            self.subtree_byte_span = self.subtree_byte_span - removed + inserted
        }
        ok
    }
}
fn shift(g: &mut Gaps, mut start: usize, removed: usize, inserted: usize) -> bool {
    for (gap, _) in g {
        if *gap >= start {
            if *gap - start < removed {
                return false;
            }
            *gap = *gap - removed + inserted;
            break;
        }
        start -= *gap;
    }
    true
}
#[derive(Debug, Clone)]
enum Store {
    Compact(Gaps),
    Tree(Arc<GapPage>),
}
/// Relative gaps allow prefix edits to touch only one root-to-leaf path.
#[derive(Debug, Clone)]
pub struct InlineObjects(Store, usize);
impl PartialEq for InlineObjects {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Store::Compact(a), Store::Compact(b)) => a == b,
            (Store::Tree(a), Store::Tree(b)) if Arc::ptr_eq(a, b) => true,
            _ => self.entries() == other.entries(),
        }
    }
}
impl Eq for InlineObjects {}
impl Default for InlineObjects {
    fn default() -> Self {
        Self(Store::Compact(Gaps::new()), 0)
    }
}
impl InlineObjects {
    fn new(mut absolute: Gaps) -> Self {
        let mut last = 0;
        for (pos, _) in &mut absolute {
            let current = *pos;
            *pos -= last;
            last = current;
        }
        let bytes = absolute
            .iter()
            .map(|(_, o)| 64 + o.kind.capacity() + o.payload.capacity())
            .sum();
        Self(
            if absolute.len() <= 16 {
                Store::Compact(absolute)
            } else {
                Store::Tree(GapPage::build(absolute))
            },
            bytes,
        )
    }
    pub(crate) fn visit<E>(
        &self,
        mut emit: impl FnMut(usize, &InlineObject) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), E> {
        fn walk<E>(
            page: &GapPage,
            visit: &mut impl FnMut(&Gaps) -> std::result::Result<(), E>,
        ) -> std::result::Result<(), E> {
            match &page.entries {
                Entries::Leaf(gaps) => visit(gaps),
                Entries::Branch(children) => children.iter().try_for_each(|c| walk(c, visit)),
            }
        }
        let mut pos = 0;
        let mut visit = |gaps: &Gaps| {
            for (gap, obj) in gaps {
                pos += gap;
                emit(pos, obj)?;
            }
            Ok(())
        };
        match &self.0 {
            Store::Compact(gaps) => visit(gaps),
            Store::Tree(root) => walk(root, &mut visit),
        }
    }
    /// Materialize absolute offsets for interchange or inspection.
    pub fn entries(&self) -> Vec<(usize, InlineObject)> {
        let mut entries = Vec::new();
        self.visit(|pos, obj| {
            entries.push((pos, obj.clone()));
            Ok::<_, std::convert::Infallible>(())
        })
        .unwrap();
        entries
    }
    /// Whether there are no sentinels.
    pub fn is_empty(&self) -> bool {
        matches!(&self.0,Store::Compact(g) if g.is_empty())
    }
    fn splice(&mut self, r: Range<usize>, other: &InlineContent) {
        if other.objects.is_empty()
            && match &mut self.0 {
                Store::Compact(g) => shift(g, r.start, r.len(), other.len()),
                Store::Tree(root) => Arc::make_mut(root).shift(r.start, r.len(), other.len()),
            }
        {
            return;
        }
        let mut all = self.entries();
        all.retain(|(p, _)| !r.contains(p));
        for (p, _) in &mut all {
            if *p >= r.end {
                *p = *p - r.len() + other.len()
            }
        }
        all.extend(
            other
                .objects
                .entries()
                .into_iter()
                .map(|(p, o)| (r.start + p, o)),
        );
        all.sort_by_key(|p| p.0);
        *self = Self::new(all.into());
    }
}
/// Inline storage with hysteresis for long paragraphs.
#[derive(Debug, Clone)]
pub enum BlockText {
    /// Contiguous small paragraph.
    Compact(Arc<str>),
    /// Shared editor rope.
    Rope(Box<Rope>),
}
impl PartialEq for BlockText {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Compact(a), Self::Compact(b)) => a == b,
            (Self::Rope(a), Self::Rope(b)) => a == b,
            (Self::Rope(r), Self::Compact(s)) | (Self::Compact(s), Self::Rope(r)) => {
                r.as_ref() == s.as_ref()
            }
        }
    }
}
impl Eq for BlockText {}
impl BlockText {
    fn new(s: &str) -> Self {
        if s.len() > 16384 {
            Self::Rope(Box::new(Rope::from_text(s)))
        } else {
            Self::Compact(s.into())
        }
    }
    fn splice(&mut self, r: Range<usize>, insert: &str) -> Result<()> {
        match self {
            Self::Compact(s) => {
                let mut text = s.to_string();
                text.replace_range(r, insert);
                *self = Self::new(&text)
            }
            Self::Rope(rope) => {
                rope.replace_range(r, insert).map_err(|_| InvalidBoundary)?;
                if rope.len_bytes() < 8192 {
                    *self = Self::Compact(rope.to_string().into())
                }
            }
        }
        Ok(())
    }
    fn valid(&self, p: usize, public: bool) -> bool {
        match self {
            Self::Compact(s) => {
                s.is_char_boundary(p)
                    && (!public
                        || p == s.len()
                        || s[p..].starts_with(OBJECT)
                        || s[..p].ends_with(OBJECT)
                        || s.grapheme_indices(true).any(|(i, _)| i == p))
            }
            Self::Rope(rope) => {
                rope.is_char_boundary(p)
                    && (!public
                        || rope.char_at(p) == Some(OBJECT)
                        || rope.char_before(p) == Some(OBJECT)
                        || rope.snap_grapheme_floor(p) == p)
            }
        }
    }
}
/// Validated rich text with a bijection between sentinels and objects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineContent {
    text: BlockText,
    marks: AttributedSpans,
    objects: InlineObjects,
    utf16: usize,
}
impl Default for InlineContent {
    fn default() -> Self {
        Self::plain("")
    }
}
impl InlineContent {
    /// Copy an editable byte interval, rebasing objects and clipped attributes.
    pub fn slice(&self, range: Range<usize>) -> Result<Self> {
        if range.start > range.end || !self.valid(range.start, true) || !self.valid(range.end, true)
        {
            return Err(InvalidBoundary);
        }
        if range == (0..self.len()) {
            return Ok(self.clone());
        }
        let text = match &self.text {
            BlockText::Compact(s) => s[range.clone()].to_owned(),
            BlockText::Rope(r) => r
                .slice(range.clone())
                .map_err(|_| InvalidBoundary)?
                .to_string(),
        };
        let mut objects = Gaps::new();
        self.objects.visit(|pos, obj| {
            if range.contains(&pos) {
                objects.push((pos - range.start, obj.clone()));
            }
            Ok::<_, DocError>(())
        })?;
        let mut marks = AttributedSpans::default();
        for span in self.marks.spans() {
            let start = span.range.start.max(range.start);
            let end = span.range.end.min(range.end);
            if start < end {
                marks.0.push(MarkSpan::new(
                    start - range.start..end - range.start,
                    span.mark.clone(),
                ));
            }
        }
        // Clipping may tie previously distinct starts, changing paint order.
        marks.normalize();
        Ok(Self {
            text: BlockText::new(&text),
            utf16: text.encode_utf16().count(),
            marks,
            objects: InlineObjects::new(objects),
        })
    }
    /// Plain input with unattached sentinels sanitized.
    pub fn plain(s: &str) -> Self {
        if s.contains(OBJECT) {
            return Self::plain(&s.replace(OBJECT, "�"));
        }
        Self {
            text: BlockText::new(s),
            marks: AttributedSpans::default(),
            objects: InlineObjects::default(),
            utf16: s.encode_utf16().count(),
        }
    }
    /// Import canonical scalar-aligned spans and ordered object positions.
    pub fn from_parts(
        s: &str,
        objects: Vec<(usize, InlineObject)>,
        marks: Vec<MarkSpan>,
    ) -> Result<Self> {
        if s.match_indices(OBJECT)
            .map(|x| x.0)
            .ne(objects.iter().map(|x| x.0))
        {
            return Err(Schema);
        }
        let mut spans = AttributedSpans::default();
        let mut ends = [0; 8];
        for m in &marks {
            let end = &mut ends[m.mark.paint_priority() as usize];
            if m.range.is_empty()
                || m.range.start < *end
                || !s.is_char_boundary(m.range.start)
                || !s.is_char_boundary(m.range.end)
            {
                return Err(Schema);
            }
            *end = m.range.end;
        }
        spans.0 = marks.clone();
        spans.normalize();
        if spans.0 != marks {
            return Err(Schema);
        }
        Ok(Self {
            text: BlockText::new(s),
            marks: spans,
            objects: InlineObjects::new(objects.into()),
            utf16: s.encode_utf16().count(),
        })
    }
    /// Backing text representation.
    pub fn storage(&self) -> &BlockText {
        &self.text
    }
    /// Materialized UTF-8 text.
    pub fn text(&self) -> String {
        match &self.text {
            BlockText::Compact(s) => s.to_string(),
            BlockText::Rope(r) => r.to_string(),
        }
    }
    /// Number of bytes.
    pub fn len(&self) -> usize {
        match &self.text {
            BlockText::Compact(s) => s.len(),
            BlockText::Rope(r) => r.len_bytes(),
        }
    }
    /// Empty body.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Inline runs.
    pub fn marks(&self) -> &AttributedSpans {
        &self.marks
    }
    /// Attached object positions.
    pub fn objects(&self) -> &InlineObjects {
        &self.objects
    }
    pub(crate) fn is_plain(&self) -> bool {
        self.marks.0.is_empty() && self.objects.is_empty()
    }
    pub(crate) fn valid(&self, p: usize, public: bool) -> bool {
        p <= self.len() && self.text.valid(p, public)
    }
    pub(crate) fn utf16(&self, p: usize) -> Result<usize> {
        if p == self.len() {
            return Ok(self.utf16);
        }
        match &self.text {
            BlockText::Compact(s) => Ok(s.get(..p).ok_or(InvalidBoundary)?.encode_utf16().count()),
            BlockText::Rope(r) => r.byte_to_utf16(p).map_err(|_| InvalidBoundary),
        }
    }
    pub(crate) fn paint(&mut self, span: MarkSpan, add: bool) -> Result<()> {
        if span.range.is_empty()
            || !self.valid(span.range.start, true)
            || !self.valid(span.range.end, true)
        {
            return Err(InvalidBoundary);
        }
        self.marks.paint(span, add);
        Ok(())
    }
    pub(crate) fn splice(&mut self, r: Range<usize>, other: &Self, public: bool) -> Result<()> {
        if r.start > r.end || !self.valid(r.start, public) || !self.valid(r.end, public) {
            return Err(InvalidBoundary);
        }
        self.utf16 = (self.utf16 - (self.utf16(r.end)? - self.utf16(r.start)?))
            .checked_add(other.utf16)
            .ok_or(CapacityExhausted)?;
        self.text.splice(r.clone(), &other.text())?;
        self.objects.splice(r.clone(), other);
        self.marks.splice(r.clone(), other.len(), None);
        self.marks.0.extend(other.marks.0.iter().map(|s| MarkSpan {
            range: s.range.start + r.start..s.range.end + r.start,
            mark: s.mark.clone(),
        }));
        self.marks.normalize();
        Ok(())
    }
}
impl InlineContent {
    pub(crate) fn bytes(&self) -> usize {
        self.len()
            + self
                .marks
                .0
                .iter()
                .map(|s| {
                    size_of::<MarkSpan>()
                        + if let MarkKind::Link(url) = &s.mark {
                            url.capacity()
                        } else {
                            0
                        }
                })
                .sum::<usize>()
            + self.objects.1
    }
}

#[cfg(feature = "stream")]
impl InlineContent {
    // Streaming code uses a rope from the first append, even below the normal
    // promotion threshold. Never rebuild a compact prefix on each byte.
    pub(super) fn append_code(&mut self, delta: &str) -> Result<()> {
        debug_assert!(self.is_plain() && !delta.contains(OBJECT));
        if let BlockText::Compact(s) = &self.text {
            self.text = BlockText::Rope(Box::new(Rope::from_text(s)))
        }
        let BlockText::Rope(r) = &mut self.text else {
            unreachable!()
        };
        let end = r.len_bytes();
        r.replace_range(end..end, delta)
            .map_err(|_| CapacityExhausted)?;
        self.utf16 += delta.encode_utf16().count();
        Ok(())
    }
}
