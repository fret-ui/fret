use super::*;
use crate::format::{Builder, Run, item, runs, safe_url};
use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};
use std::fmt::Write;

/// Import CommonMark with tables, task lists and strikethrough. Raw HTML
/// events carry no authority and are discarded.
pub fn import_markdown(input: &str, limits: DecodeLimits) -> Result<Vec<Block>> {
    let mut out = Builder::new(input, limits)?;
    let mut scopes = vec![];
    let mut lists = vec![];
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH;
    for event in Parser::new_ext(input, options) {
        match event {
            Event::Start(tag) => {
                scopes.push(out.scope());
                match tag {
                    Tag::Paragraph => out.start(BlockKind::Paragraph)?,
                    Tag::Heading { level, .. } => {
                        out.start(BlockKind::Heading { level: level as u8 })?
                    }
                    Tag::BlockQuote(_) => out.start(BlockKind::Quote)?,
                    Tag::List(n) => lists.push(n.map(|n| n.clamp(1, u32::MAX as u64) as u32)),
                    Tag::Item => out.start(item(lists.last_mut().ok_or(Schema)?))?,
                    Tag::Table(_) => out.start(BlockKind::Table { columns: vec![] })?,
                    Tag::TableHead | Tag::TableRow => out.row()?,
                    Tag::TableCell => out.cell()?,
                    Tag::CodeBlock(kind) => {
                        let language = match kind {
                            CodeBlockKind::Fenced(info) => info
                                .split_whitespace()
                                .next()
                                .unwrap_or_default()
                                .to_owned(),
                            CodeBlockKind::Indented => String::new(),
                        };
                        out.start(BlockKind::CodeBlock { language })?;
                    }
                    Tag::Strong => out.mark(MarkKind::Bold),
                    Tag::Emphasis => out.mark(MarkKind::Italic),
                    Tag::Strikethrough => out.mark(MarkKind::Strike),
                    Tag::Link { dest_url, .. } => {
                        if let Some(url) = safe_url(&dest_url) {
                            out.mark(MarkKind::Link(url.to_owned()))
                        }
                    }
                    _ => {}
                }
            }
            Event::End(tag) => {
                if tag == TagEnd::CodeBlock {
                    out.trim_code_lf()
                }
                if matches!(tag, TagEnd::List(_)) {
                    lists.pop();
                }
                out.end(scopes.pop().ok_or(Schema)?)?;
            }
            Event::Text(s) => out.text(&s)?,
            Event::Code(s) => {
                let before = out.scope();
                out.mark(MarkKind::Code);
                out.text(&s)?;
                out.end(before)?;
            }
            Event::SoftBreak => out.text(" ")?,
            Event::HardBreak => out.text("\n")?,
            Event::TaskListMarker(checked) => out.task(checked),
            Event::Rule => {
                let before = out.scope();
                out.start(BlockKind::Divider)?;
                out.end(before)?;
            }
            _ => {}
        }
    }
    out.finish()
}

fn ticks(text: &str, min: usize) -> String {
    let longest = text
        .as_bytes()
        .split(|&b| b != b'`')
        .map(<[u8]>::len)
        .max()
        .unwrap_or(0);
    "`".repeat(min.max(longest + 1))
}
fn inline(c: &InlineContent, cell: bool) -> String {
    let mut result = String::new();
    let mut text = None;
    let mut delimiter = String::new();
    runs(c, true, |run| match run {
        Run::Text(s) => {
            for ch in s.chars() {
                if ch == '\n' {
                    result.push_str(if cell { " " } else { "\\\n" });
                    continue;
                }
                if delimiter.is_empty() && ch.is_ascii_punctuation() || cell && ch == '|' {
                    result.push('\\')
                }
                result.push(ch);
            }
        }
        Run::Open(span) | Run::Close(span) => {
            let open = matches!(run, Run::Open(_));
            match &span.mark {
                MarkKind::Bold => result.push_str("**"),
                MarkKind::Italic => result.push('*'),
                MarkKind::Strike => result.push_str("~~"),
                MarkKind::Code => {
                    if open {
                        let body = &text.get_or_insert_with(|| c.text())[span.range.clone()];
                        delimiter = ticks(body, 1);
                        if body.starts_with('`')
                            || body.ends_with('`')
                            || body.starts_with(' ')
                                && body.ends_with(' ')
                                && !body.trim().is_empty()
                        {
                            delimiter.push(' ')
                        }
                        result.push_str(&delimiter);
                    } else {
                        result.extend(delimiter.chars().rev());
                        delimiter.clear()
                    }
                }
                MarkKind::Link(url) => {
                    if let Some(url) = safe_url(url) {
                        if open {
                            result.push('[')
                        } else {
                            result.push_str("](<");
                            for ch in url.chars() {
                                if ch.is_ascii_control() {
                                    continue;
                                }
                                if matches!(ch, '<' | '>' | '\\' | '&' | '|') {
                                    result.push('\\')
                                }
                                result.push(ch)
                            }
                            result.push_str(">)");
                        }
                    }
                }
                _ => {}
            }
        }
    });
    result
}
fn flow(blocks: &[Block]) -> String {
    let mut out = String::new();
    let mut delimiter = '.';
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n")
        }
        match &b.kind {
            BlockKind::CodeBlock { language } => {
                let body = b.content.text();
                let fence = ticks(&body, 3);
                let lang = language.split(['`', '\r', '\n']).next().unwrap_or_default();
                write!(out, "{fence}{lang}\n{body}\n{fence}").unwrap();
            }
            BlockKind::Divider => out.push_str("---"),
            BlockKind::Table { columns } => {
                for (row, line) in b.children.iter().enumerate() {
                    if row > 0 {
                        out.push('\n')
                    }
                    out.push('|');
                    for c in &line.children {
                        write!(out, " {} |", inline(&c.content, true)).unwrap()
                    }
                    if row == 0 {
                        write!(out, "\n|{}", " --- |".repeat(columns.len())).unwrap()
                    }
                }
            }
            _ => {
                let (marker, indent) = match b.kind {
                    BlockKind::Heading { level } => {
                        (format!("{} ", "#".repeat(level as usize)), String::new())
                    }
                    BlockKind::OrderedListItem { start } => {
                        if i > 0
                            && let BlockKind::OrderedListItem { start: previous } =
                                blocks[i - 1].kind
                        {
                            if previous.checked_add(1) != Some(start) {
                                delimiter = if delimiter == '.' { ')' } else { '.' };
                            }
                        } else {
                            delimiter = '.';
                        }
                        let marker = format!("{start}{delimiter} ");
                        let indent = " ".repeat(marker.len());
                        (marker, indent)
                    }
                    BlockKind::BulletListItem => ("- ".into(), "  ".into()),
                    BlockKind::TaskListItem { checked } => (
                        format!("- [{}] ", if checked { 'x' } else { ' ' }),
                        "  ".into(),
                    ),
                    BlockKind::Quote | BlockKind::Toggle { .. } | BlockKind::Callout { .. } => {
                        ("> ".into(), "> ".into())
                    }
                    _ => (String::new(), String::new()),
                };
                let mut body = inline(&b.content, false);
                if !b.children.is_empty() {
                    body.push_str("\n\n");
                    body.push_str(&flow(&b.children))
                }
                out.push_str(&marker);
                out.push_str(&body.replace('\n', &format!("\n{indent}")));
            }
        }
    }
    out
}
/// Render an identity-free flow to Markdown.
pub fn export_blocks_markdown(blocks: &[Block]) -> String {
    flow(blocks)
}
/// Render the entire structural document to Markdown.
pub fn export_markdown(doc: &DocState) -> String {
    flow(&doc.export_blocks())
}
impl DocSlice {
    /// Render this slice as Markdown, degrading unsupported decorations to text.
    pub fn to_markdown(&self) -> String {
        match self {
            Self::Inline(c) => inline(c, false),
            Self::Blocks(b) | Self::Fragment(b, _) => flow(b),
        }
    }
    /// Import a single paragraph as an inline slice and other flows as blocks.
    pub fn from_markdown(input: &str, limits: DecodeLimits) -> Result<Self> {
        import_markdown(input, limits).map(Self::imported)
    }
}
