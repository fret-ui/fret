//! Shared, bounded assembly of format events into canonical document values.
use super::*;

pub(super) fn safe_url(s: &str) -> Option<&str> {
    let s = s.trim_matches(|c: char| c.is_ascii_whitespace() || c.is_ascii_control());
    let head = s.split(['/', '?', '#']).next()?;
    if let Some((scheme, _)) = head.split_once(':')
        && !["http", "https", "mailto"]
            .iter()
            .any(|s| scheme.eq_ignore_ascii_case(s))
    {
        return None;
    }
    Some(s)
}

pub(super) fn item(next: &mut Option<u32>) -> BlockKind {
    if let Some(n) = next {
        let start = *n;
        *n = n.saturating_add(1);
        BlockKind::OrderedListItem { start }
    } else {
        BlockKind::BulletListItem
    }
}

impl DocSlice {
    pub(super) fn imported(mut blocks: Vec<Block>) -> Self {
        if blocks.len() == 1 && blocks[0].kind == BlockKind::Paragraph {
            Self::Inline(Arc::new(blocks.pop().unwrap().content))
        } else {
            Self::Blocks(blocks)
        }
    }
}

// There can be arbitrarily many nested tags but at most one active value
// per paint family. Emit coalesced spans as text arrives, even for nested links.
#[derive(Default)]
struct BodyBuilder {
    text: String,
    spans: Vec<MarkSpan>,
    last: [Option<usize>; 8],
    #[cfg(feature = "html")]
    pending_space: bool,
}
impl BodyBuilder {
    fn push(&mut self, text: &str, marks: &[Vec<MarkKind>]) {
        let start = self.text.len();
        self.text.push_str(text);
        for (i, family) in marks.iter().enumerate() {
            let Some(mark) = family.last() else { continue };
            if let Some(j) = self.last[i]
                && self.spans[j].range.end == start
                && self.spans[j].mark == *mark
            {
                self.spans[j].range.end = self.text.len();
            } else {
                self.last[i] = Some(self.spans.len());
                self.spans
                    .push(MarkSpan::new(start..self.text.len(), mark.clone()));
            }
        }
    }
    fn finish(self) -> Result<InlineContent> {
        if self.spans.is_empty() {
            return Ok(InlineContent::plain(&self.text));
        }
        InlineContent::from_parts(&self.text.replace(OBJECT, "�"), vec![], self.spans)
    }
}
struct Frame {
    serial: usize,
    block: Block,
    body: BodyBuilder,
    header_used: bool,
}
#[derive(Clone, Copy)]
pub(super) struct Scope(usize, usize);

pub(super) struct Builder {
    remaining: usize,
    depth: usize,
    serial: usize,
    stack: Vec<Frame>,
    roots: Vec<Block>,
    marks: [Vec<MarkKind>; 8],
    order: Vec<usize>,
}
impl Builder {
    pub fn new(input: &str, limits: DecodeLimits) -> Result<Self> {
        if input.len() > limits.max_bytes {
            return Err(DocError::Clipboard);
        }
        if limits.max_depth == 0 {
            return Err(DocError::Depth);
        }
        Ok(Self {
            remaining: limits.max_blocks,
            depth: limits.max_depth.min(64) as usize,
            serial: 0,
            stack: vec![],
            roots: vec![],
            marks: Default::default(),
            order: vec![],
        })
    }
    pub fn scope(&self) -> Scope {
        Scope(self.serial, self.order.len())
    }
    pub fn kind(&self) -> Option<&BlockKind> {
        self.stack.last().map(|f| &f.block.kind)
    }
    pub fn mark(&mut self, mark: MarkKind) {
        let index = mark.paint_priority() as usize;
        self.order.push(index);
        self.marks[index].push(mark);
    }
    #[cfg(feature = "html")]
    pub fn html_text(&mut self, s: &str) -> Result<()> {
        if self.kind().is_some_and(BlockKind::code) {
            return self.text(s);
        }
        for part in s.split_inclusive([' ', '\t', '\r', '\n', '\x0c']) {
            let word = part.trim_end_matches([' ', '\t', '\r', '\n', '\x0c']);
            if !word.is_empty() {
                if let Some(f) = self.stack.last_mut()
                    && f.block.children.is_empty()
                    && std::mem::take(&mut f.body.pending_space)
                {
                    // Only carry marks that span both sides of the space.
                    let at = f.body.text.len();
                    f.body.text.push(' ');
                    for (last, family) in f.body.last.iter().zip(&self.marks) {
                        if let Some(i) = *last
                            && f.body.spans[i].range.end == at
                            && family.last() == Some(&f.body.spans[i].mark)
                        {
                            f.body.spans[i].range.end += 1;
                        }
                    }
                }
                self.text(word)?;
            }
            if part != word
                && let Some(f) = self.stack.last_mut()
            {
                f.body.pending_space = !f.body.text.is_empty() && !f.body.text.ends_with('\n');
            }
        }
        Ok(())
    }
    pub fn text(&mut self, s: &str) -> Result<()> {
        if s.is_empty() {
            return Ok(());
        }
        if self
            .stack
            .last()
            .is_none_or(|f| !f.block.children.is_empty())
        {
            self.start(BlockKind::Paragraph)?;
        }
        let frame = self.stack.last_mut().unwrap();
        #[cfg(feature = "html")]
        {
            frame.body.pending_space = false;
        }
        if frame.block.kind.code() {
            frame.body.text.push_str(s)
        } else {
            frame.body.push(s, &self.marks)
        }
        Ok(())
    }
    pub fn task(&mut self, checked: bool) {
        if let Some(f) = self.stack.iter_mut().rev().find(|f| f.block.kind.list()) {
            f.block.kind = BlockKind::TaskListItem { checked };
        }
    }
    fn charge(&mut self, count: usize) -> Result<()> {
        self.remaining = self
            .remaining
            .checked_sub(count)
            .ok_or(DocError::Clipboard)?;
        Ok(())
    }
    fn push(&mut self, kind: BlockKind) -> Result<()> {
        self.charge(1)?;
        self.serial += 1;
        self.stack.push(Frame {
            serial: self.serial,
            block: Block {
                kind,
                ..Block::default()
            },
            body: BodyBuilder::default(),
            header_used: false,
        });
        Ok(())
    }
    pub fn start(&mut self, kind: BlockKind) -> Result<()> {
        if kind == BlockKind::Paragraph
            && let Some(top) = self.stack.last_mut()
            && top.block.kind.container()
            && top.body.text.is_empty()
            && top.block.children.is_empty()
            && !top.header_used
        {
            top.header_used = true;
            return Ok(());
        }
        // Hoist by sealing incompatible ancestors first. Serial numbers make
        // later end events for those ancestors harmless and preserve order.
        let required = if matches!(kind, BlockKind::Table { .. }) {
            3
        } else {
            1
        };
        while let Some(k) = self.kind() {
            if k.accepts_flow_child(&kind) && self.stack.len() + required <= self.depth {
                break;
            }
            self.close()?;
        }
        self.push(kind)
    }
    pub fn row(&mut self) -> Result<()> {
        self.end_row()?;
        if matches!(self.kind(), Some(BlockKind::Table { .. })) {
            self.push(BlockKind::TableRow)?
        }
        Ok(())
    }
    pub fn cell(&mut self) -> Result<()> {
        self.end_cell()?;
        if matches!(self.kind(), Some(BlockKind::Table { .. })) {
            self.row()?
        }
        if self.kind() == Some(&BlockKind::TableRow) {
            self.push(BlockKind::TableCell)?
        }
        Ok(())
    }
    pub fn end_cell(&mut self) -> Result<()> {
        if self.kind() == Some(&BlockKind::TableCell) {
            self.close()?
        }
        Ok(())
    }
    pub fn end_row(&mut self) -> Result<()> {
        self.end_cell()?;
        if self.kind() == Some(&BlockKind::TableRow) {
            self.close()?
        }
        Ok(())
    }
    #[cfg(feature = "markdown")]
    pub fn trim_code_lf(&mut self) {
        if let Some(f) = self.stack.last_mut()
            && f.body.text.ends_with('\n')
        {
            f.body.text.pop();
        }
    }
    #[cfg(feature = "html")]
    pub fn language(&mut self, language: String) {
        if let Some(f) = self.stack.last_mut()
            && f.block.kind.code()
        {
            f.block.kind = BlockKind::CodeBlock { language }
        }
    }
    fn close(&mut self) -> Result<()> {
        let Frame {
            mut block, body, ..
        } = self.stack.pop().unwrap();
        block.content = body.finish()?;
        if let BlockKind::Table { columns } = &mut block.kind {
            let width = block
                .children
                .iter()
                .map(|r| r.children.len())
                .max()
                .unwrap_or(0);
            if width == 0 {
                self.remaining += 1 + block.children.len();
                return Ok(());
            }
            if self.depth < 3 {
                // Even a root table cannot fit. Retain each cell's formatting
                // and row-major order without publishing orphan grid records.
                self.remaining += 1 + block.children.len();
                for row in block.children {
                    for mut cell in row.children {
                        cell.kind = BlockKind::Paragraph;
                        self.roots.push(cell);
                    }
                }
                return Ok(());
            }
            for row in &block.children {
                self.charge(width - row.children.len())?
            }
            for row in &mut block.children {
                row.children
                    .resize_with(width, || Block::new(BlockKind::TableCell, ""));
            }
            *columns = (0..width).map(|n| n.to_string()).collect();
        }
        if let Some(parent) = self.stack.last_mut() {
            parent.block.children.push(block)
        } else {
            self.roots.push(block)
        }
        Ok(())
    }
    pub fn unmark(&mut self, scope: Scope) {
        while self.order.len() > scope.1 {
            self.marks[self.order.pop().unwrap()].pop();
        }
    }
    pub fn end(&mut self, scope: Scope) -> Result<()> {
        self.unmark(scope);
        while self.stack.last().is_some_and(|f| f.serial > scope.0) {
            self.close()?
        }
        Ok(())
    }
    pub fn finish(mut self) -> Result<Vec<Block>> {
        self.end(Scope(0, 0))?;
        for block in &self.roots {
            block.validate(1, self.depth as u16)?
        }
        Ok(self.roots)
    }
}

// Split crossing intervals only where required to produce well-nested tags.
pub(super) enum Run<'a> {
    Open(&'a MarkSpan),
    Text(&'a str),
    Close(&'a MarkSpan),
}
pub(super) fn runs(body: &InlineContent, literal_code: bool, mut emit: impl FnMut(Run<'_>)) {
    let text = body.text().replace(OBJECT, "�");
    let mut active: Vec<&MarkSpan> = vec![];
    let mut stack: Vec<&MarkSpan> = vec![];
    let mut spans = body.marks().spans().iter().peekable();
    let mut at = 0;
    loop {
        active.retain(|s| s.range.end > at);
        while let Some(span) = spans.next_if(|s| s.range.start == at) {
            active.push(span)
        }
        active.sort_by_key(|s| (std::cmp::Reverse(s.range.end), s.mark == MarkKind::Code));
        // Literal code can sit inside a link or emphasis, but no delimiter
        // can open or close inside its backticks. Equal ranges wrap the code.
        let code = active
            .iter()
            .find(|s| literal_code && s.mark == MarkKind::Code);
        let visible = active.iter().filter(|s| {
            code.is_none_or(|c| s.range.start <= c.range.start && s.range.end >= c.range.end)
        });
        let keep = visible
            .clone()
            .zip(&stack)
            .take_while(|(a, b)| std::ptr::eq(**a, **b))
            .count();
        for s in stack.drain(keep..).rev() {
            emit(Run::Close(s))
        }
        for &s in visible.skip(keep) {
            emit(Run::Open(s));
            stack.push(s)
        }
        if at == text.len() {
            break;
        }
        let next = spans
            .peek()
            .map_or(text.len(), |s| s.range.start)
            .min(active.last().map_or(text.len(), |s| s.range.end));
        emit(Run::Text(&text[at..next]));
        at = next;
    }
}
