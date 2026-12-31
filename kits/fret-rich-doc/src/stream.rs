use super::*;

/// Work performed by the speculative preview, excluding the final full parse.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct StreamStats {
    /// Input bytes including pending UTF-8 fragments.
    pub total_bytes: usize,
    /// Calls to the Markdown parser for previews.
    pub preview_reparses: usize,
    /// Total lengths of all inputs to those calls.
    pub preview_bytes_parsed: usize,
    /// Bytes consumed directly by the open-fence scanner.
    pub fence_fast_bytes: usize,
}
/// Visible difference relative to the previous preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamChange<'a> {
    /// No reconciliation required, even if the stable boundary advanced.
    Unchanged,
    /// Only the final code block grew.
    CodeAppend {
        /// Old byte length.
        offset: usize,
        /// New text.
        delta: &'a str,
    },
    /// Reconcile starting at the previous stable boundary.
    ReplaceTail,
}
/// Borrowed, schema-valid snapshot, valid until the next push. Reference
/// links and other nonlocal Markdown constructs settle only at finish.
#[derive(Debug, Clone, Copy)]
pub struct StreamPreview<'a> {
    blocks: &'a [Block],
    stable: usize,
    change: StreamChange<'a>,
}
impl<'a> StreamPreview<'a> {
    /// Entire current flow, including the provisional tail.
    pub fn blocks(&self) -> &'a [Block] {
        self.blocks
    }
    /// Count of leading blocks that subsequent previews will retain.
    pub fn stable_len(&self) -> usize {
        self.stable
    }
    /// Changes since the preceding successful push.
    pub fn change(&self) -> StreamChange<'a> {
        self.change
    }
    /// Fast path when only the last code block grew since the previous push.
    /// Supply its identity from the already applied previous preview.
    pub fn code_append(&self, id: RichBlockId) -> Option<Step> {
        let StreamChange::CodeAppend { offset: at, delta } = self.change else {
            return None;
        };
        Some(Step::ReplaceCodeText(
            id,
            ChangeSet::from_edits(at, [TextEdit::insert(at, delta)]).ok()?,
        ))
    }
}

/// An unfinished top-level fenced block. Hold a possible delimiter in the
/// source buffer until disambiguated, without rescanning its prefix on push.
#[derive(Debug)]
struct Fence {
    marker: u8,
    width: usize,
    indent: usize,
    spaces: usize,
    run: usize,
    trailing: bool,
    literal: bool,
    newline: bool,
}
impl Fence {
    fn open(line: &str) -> Option<(Self, String)> {
        let body = line.trim_start_matches(' ');
        let indent = line.len() - body.len();
        let marker = *body.as_bytes().first()?;
        if indent > 3 || !matches!(marker, b'`' | b'~') {
            return None;
        }
        let width = body.bytes().take_while(|&b| b == marker).count();
        let info = &body[width..];
        if width < 3 || marker == b'`' && info.contains('`') {
            return None;
        }
        let language = info
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        Some((
            Self {
                marker,
                width,
                indent,
                spaces: 0,
                run: 0,
                trailing: false,
                literal: false,
                newline: false,
            },
            language,
        ))
    }
    fn scan(
        &mut self,
        raw: &str,
        line: usize,
        part: Range<usize>,
        complete: bool,
        delta: &mut String,
    ) -> bool {
        let mut from = part.start;
        if !self.literal {
            for &byte in &raw.as_bytes()[part.clone()] {
                if byte == b' ' && self.run == 0 && self.spaces < 3 {
                    self.spaces += 1
                } else if byte == self.marker && !self.trailing {
                    self.run += 1
                } else if byte == b' ' && self.run >= self.width {
                    self.trailing = true
                } else {
                    self.literal = true;
                    break;
                }
            }
            if !self.literal && !complete {
                return false;
            }
            if !self.literal && self.run >= self.width {
                return true;
            }
            if self.newline {
                delta.push('\n')
            }
            from = line + self.spaces.min(self.indent);
        }
        delta.push_str(&raw[from..part.end]);
        if complete {
            self.spaces = 0;
            self.run = 0;
            self.trailing = false;
            self.literal = false;
            self.newline = true;
        }
        false
    }
}
fn list_or_quote(line: &str) -> bool {
    let s = line.trim_start();
    let tail = s.trim_start_matches(|c: char| c.is_ascii_digit());
    s.starts_with('>')
        || (if tail.len() < s.len() {
            tail.strip_prefix(['.', ')'])
        } else {
            s.strip_prefix(['-', '+', '*'])
        })
        .is_some_and(|t| t.is_empty() || t.starts_with([' ', '\t']))
}
fn count(blocks: &[Block]) -> usize {
    blocks.iter().map(|b| 1 + count(&b.children)).sum()
}

#[derive(Debug, Default)]
struct Preview {
    blocks: Vec<Block>,
    stable: usize,
    records: usize,
    tail: usize,
    parsed: usize,
    attempted: usize,
    geometric_only: bool,
    changed: bool,
    scan: usize,
    line: usize,
    container: bool,
    blank: bool,
    fence: Option<Fence>,
    delta: String,
    stats: StreamStats,
}
impl Preview {
    fn parse(&mut self, raw: &str, to: usize, mut limits: DecodeLimits, commit: bool) {
        if self.parsed != to {
            self.stats.preview_reparses += 1;
            self.stats.preview_bytes_parsed += to - self.tail;
            limits.max_blocks -= self.records;
            self.attempted = to;
            let Ok(tail) = import_markdown(&raw[self.tail..to], limits) else {
                // An unfinished definition can still disappear. Do not publish
                // a partial forest or use a failed parse as a stable boundary.
                self.geometric_only |= commit;
                return;
            };
            if self.blocks[self.stable..] != tail {
                self.changed = true;
                self.blocks.truncate(self.stable);
                self.blocks.extend(tail);
            }
            self.parsed = to;
        }
        if commit {
            self.records += count(&self.blocks[self.stable..]);
            self.stable = self.blocks.len();
            self.tail = to;
            self.container = false;
        }
    }
    fn append(&mut self) -> Result<()> {
        if !self.delta.is_empty() {
            if self.delta.contains(OBJECT) {
                self.delta = self.delta.replace(OBJECT, "�")
            }
            self.blocks
                .last_mut()
                .ok_or(Schema)?
                .content
                .append_code(&self.delta)?;
        }
        Ok(())
    }
    fn update(&mut self, raw: &str, limits: DecodeLimits) -> Result<StreamPreview<'_>> {
        let previous = self
            .fence
            .as_ref()
            .map(|_| self.blocks.last().unwrap().content.len());
        self.changed = false;
        self.delta.clear();
        // A trailing CR may yet become CRLF. Consume it with the next part.
        let end = raw.strip_suffix('\r').unwrap_or(raw).len();
        while !self.geometric_only && self.scan < end {
            let start = self.scan;
            let stop = raw[start..end].find('\n').map_or(end, |i| start + i);
            let complete = stop < end;
            self.scan = stop + usize::from(complete);
            let content_end = stop
                - usize::from(complete && stop > self.line && raw.as_bytes()[stop - 1] == b'\r');
            if let Some(fence) = &mut self.fence {
                // Tabs expand to column stops. Leave ambiguous indentation
                // and all later boundaries to the full Markdown parser.
                if fence.indent > 0
                    && !fence.literal
                    && fence.run == 0
                    && raw[start..content_end]
                        .trim_start_matches(' ')
                        .starts_with('\t')
                {
                    self.fence = None;
                    self.delta.clear();
                    self.geometric_only = true;
                    self.parsed = self.tail;
                    self.attempted = self.tail;
                    break;
                }
                self.stats.fence_fast_bytes += self.scan - start;
                if fence.scan(
                    raw,
                    self.line,
                    start..content_end,
                    complete,
                    &mut self.delta,
                ) {
                    self.append()?;
                    self.changed |= !self.delta.is_empty();
                    self.delta.clear();
                    self.fence = None;
                    self.tail = self.scan;
                    self.parsed = self.scan;
                    self.attempted = self.scan;
                    self.stable = self.blocks.len();
                    self.records += 1;
                }
            } else if complete {
                let line = &raw[self.line..content_end];
                let blank = line.trim_ascii().is_empty();
                let nested = list_or_quote(line);
                if self.container
                    && self.blank
                    && !blank
                    && !nested
                    && !line.starts_with([' ', '\t'])
                {
                    self.parse(raw, self.line, limits, true);
                }
                self.container |= nested;
                // An unindented opener interrupts a lazy list or quote
                // continuation even without a preceding blank line.
                if (!self.container || !line.starts_with(' '))
                    && let Some((fence, language)) = Fence::open(line)
                {
                    let opener = Block::new(BlockKind::CodeBlock { language }, "");
                    // The parser may already have emitted the complete opener
                    // before its LF arrived. Preserve it without a visible edit.
                    let known = self.line == self.tail
                        && &self.blocks[self.stable..] == std::slice::from_ref(&opener);
                    if !known {
                        self.parse(raw, self.line, limits, true);
                        if self.geometric_only || self.records >= limits.max_blocks {
                            self.geometric_only = true;
                            break;
                        }
                        self.changed = true;
                        self.blocks.push(opener);
                    }
                    self.fence = Some(fence);
                } else if blank && !self.container {
                    self.parse(raw, self.scan, limits, true);
                }
                self.blank = blank;
            }
            if complete {
                self.line = self.scan
            }
        }
        if self.fence.is_some() {
            self.changed |= previous.is_none() && !self.delta.is_empty();
            self.append()?
        } else if end > self.attempted
            && (self.attempted == self.tail
                || end - self.attempted >= ((end - self.tail) / 4).max(64))
        {
            self.parse(raw, end, limits, false);
        }
        let change = if self.changed {
            StreamChange::ReplaceTail
        } else if let Some(offset) = previous
            && !self.delta.is_empty()
        {
            StreamChange::CodeAppend {
                offset,
                delta: &self.delta,
            }
        } else {
            StreamChange::Unchanged
        };
        Ok(StreamPreview {
            blocks: &self.blocks,
            stable: self.stable,
            change,
        })
    }
}

/// Incremental Markdown preview with an authoritative final parse. Discard
/// the region after an error. Only the unfinished tail is ever reparsed.
#[derive(Debug)]
pub struct StreamRegion {
    limits: DecodeLimits,
    raw: String,
    pending: [u8; 4],
    used: usize,
    preview: Preview,
}
impl StreamRegion {
    /// Start an empty region with shared clipboard limits.
    pub fn new(limits: DecodeLimits) -> Self {
        Self {
            limits,
            raw: String::new(),
            pending: [0; 4],
            used: 0,
            preview: Preview::default(),
        }
    }
    /// Work counters since creation.
    pub fn stats(&self) -> StreamStats {
        self.preview.stats
    }
    /// Feed a complete string fragment.
    pub fn push_str(&mut self, chunk: &str) -> Result<StreamPreview<'_>> {
        self.push_bytes(chunk.as_bytes())
    }
    /// Feed arbitrary byte fragments, retaining only an incomplete UTF-8 suffix.
    pub fn push_bytes(&mut self, bytes: &[u8]) -> Result<StreamPreview<'_>> {
        if self.limits.max_depth == 0 {
            return Err(DocError::Depth);
        }
        let total = self
            .stats()
            .total_bytes
            .checked_add(bytes.len())
            .ok_or(DocError::Clipboard)?;
        if total > self.limits.max_bytes {
            return Err(DocError::Clipboard);
        }
        self.preview.stats.total_bytes = total;
        let mut rest = bytes;
        // Complete at most one scalar in the fixed buffer. On a malformed
        // continuation the offending byte starts the next decoding attempt.
        while self.used > 0 && !rest.is_empty() {
            self.pending[self.used] = rest[0];
            match std::str::from_utf8(&self.pending[..=self.used]) {
                Ok(s) => {
                    self.raw.push_str(s);
                    self.used = 0;
                }
                Err(e) if e.error_len().is_some() => {
                    self.raw.push('�');
                    self.used = 0;
                    break;
                }
                Err(_) => self.used += 1,
            }
            rest = &rest[1..];
        }
        loop {
            match std::str::from_utf8(rest) {
                Ok(text) => {
                    self.raw.push_str(text);
                    break;
                }
                Err(e) => {
                    let (valid, tail) = rest.split_at(e.valid_up_to());
                    self.raw.push_str(std::str::from_utf8(valid).unwrap());
                    if let Some(n) = e.error_len() {
                        self.raw.push('�');
                        rest = &tail[n..]
                    } else {
                        self.pending[..tail.len()].copy_from_slice(tail);
                        self.used = tail.len();
                        break;
                    }
                }
            }
        }
        if self.raw.len() > self.limits.max_bytes {
            return Err(DocError::Clipboard);
        }
        self.preview.update(&self.raw, self.limits)
    }
    /// Resolve all references, lazy continuations and unfinished syntax in one pass.
    pub fn finish(mut self) -> Result<Vec<Block>> {
        if self.used > 0 {
            self.raw.push('�')
        }
        import_markdown(&self.raw, self.limits)
    }
    /// Reconcile a contiguous sibling region under `HistoryPolicy::Skip`.
    /// Keep matching subtrees and leaf identities. Insert before deleting so
    /// replacing the entire root never creates a temporary fallback paragraph.
    pub fn reconcile_steps(
        doc: &DocState,
        parent: ParentId,
        anchor_index: usize,
        live_ids: &[RichBlockId],
        target_blocks: &[Block],
    ) -> Vec<Step> {
        let mut steps = vec![];
        let equal = |(&id, block): (&RichBlockId, &Block)| subtree_matches(doc, id, block);
        let mut keep = live_ids
            .iter()
            .zip(target_blocks)
            .take_while(|pair| equal(*pair))
            .count();
        let suffix = live_ids[keep..]
            .iter()
            .rev()
            .zip(target_blocks[keep..].iter().rev())
            .take_while(|pair| equal(*pair))
            .count();
        let live_ids = &live_ids[..live_ids.len() - suffix];
        let target_blocks = &target_blocks[..target_blocks.len() - suffix];
        // Within the changed interval, update compatible leaves in place.
        for (&id, target) in live_ids[keep..].iter().zip(&target_blocks[keep..]) {
            let Ok(node) = doc.block_by_id(id) else { break };
            if node.kind() != &target.kind
                || node.attrs() != &target.attrs
                || node.child_count() != 0
                || !target.children.is_empty()
            {
                break;
            }
            if let Some(r) = node.code() {
                if !code_matches(r, &target.content) {
                    let end = r.len_bytes();
                    let suffix;
                    let edit = match target.content.storage() {
                        BlockText::Compact(text) => {
                            let from = if text.get(..end).is_some_and(|prefix| r == prefix) {
                                end
                            } else {
                                0
                            };
                            TextEdit::replace(from, end, &text[from..])
                        }
                        BlockText::Rope(text) => {
                            // RopeSlice equality walks chunks even when the leaf
                            // boundaries differ. Only materialize the changed tail.
                            let append = text
                                .slice(0..end)
                                .ok()
                                .zip(r.slice(0..end).ok())
                                .is_some_and(|(prefix, old)| prefix == old);
                            let from = if append { end } else { 0 };
                            suffix = text.slice(from..text.len_bytes()).unwrap().to_string();
                            TextEdit::replace(from, end, &suffix)
                        }
                    };
                    let Ok(changes) = ChangeSet::from_edits(node.end(), [edit]) else {
                        break;
                    };
                    steps.push(Step::ReplaceCodeText(id, changes));
                }
            } else if let Some(body) = node.inline()
                && body != &target.content
            {
                steps.push(Step::ReplaceText(
                    id,
                    0..node.end(),
                    Arc::new(target.content.clone()),
                ));
            }
            keep += 1;
        }
        for (i, block) in target_blocks.iter().enumerate().skip(keep) {
            steps.push(Step::insert(parent, anchor_index + i, block.clone()))
        }
        steps.extend(
            live_ids[keep..]
                .iter()
                .rev()
                .copied()
                .map(Step::DeleteBlock),
        );
        steps
    }
}

fn code_matches(rope: &Rope, content: &InlineContent) -> bool {
    match content.storage() {
        BlockText::Compact(s) => rope == s.as_ref(),
        BlockText::Rope(r) => rope == r.as_ref(),
    }
}
fn subtree_matches(doc: &DocState, id: RichBlockId, target: &Block) -> bool {
    let Ok(node) = doc.block_by_id(id) else {
        return false;
    };
    node.kind() == &target.kind
        && node.attrs() == &target.attrs
        && node.child_count() == target.children.len()
        && match &node.body {
            Body::Code(r) => code_matches(r, &target.content),
            Body::Inline(c) => c.as_ref() == &target.content,
        }
        && target.children.iter().enumerate().all(|(i, child)| {
            doc.child(ParentId::Block(id), i)
                .is_some_and(|id| subtree_matches(doc, id, child))
        })
}
