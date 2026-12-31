//! A fragment reader for a deliberately small subset of HTML. No DOM,
//! navigation, style engine or executable content crosses this boundary.
use super::*;
use crate::format::{Builder, Run, Scope, item, runs, safe_url};
use std::fmt::Write;

fn decode(mut s: &str) -> String {
    let mut text = String::new();
    while let Some((head, tail)) = s.split_once('&') {
        text.push_str(head);
        s = tail;
        let Some(i) = s.find(|c: char| !c.is_ascii_alphanumeric() && c != '#') else {
            text.push('&');
            break;
        };
        let name = &s[..i];
        if !s[i..].starts_with(';') {
            text.push('&');
            continue;
        }
        let ch = match name {
            "amp" => '&',
            "lt" => '<',
            "gt" => '>',
            "quot" => '"',
            "apos" => '\'',
            "nbsp" => '\u{a0}',
            _ if name.starts_with('#') => {
                let digits = &name[1..];
                let number = if let Some(hex) = digits.strip_prefix(['x', 'X']) {
                    u32::from_str_radix(hex, 16)
                } else {
                    digits.parse()
                };
                number
                    .ok()
                    .and_then(char::from_u32)
                    .filter(|&c| c != '\0')
                    .unwrap_or('�')
            }
            _ => {
                text.push('&');
                continue;
            }
        };
        text.push(ch);
        s = &s[i + 1..];
    }
    text.push_str(s);
    text.replace('\0', "�")
}
fn color(value: &str) -> Option<u32> {
    if let Some(hex) = value.strip_prefix('#') {
        if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let n = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            3 => {
                let rgb = ((n & 0xf00) << 8) | ((n & 0xf0) << 4) | (n & 15);
                Some((rgb * 17) << 8 | 255)
            }
            6 => Some(n << 8 | 255),
            8 => Some(n),
            _ => None,
        };
    }
    let mut rgb = value.strip_prefix("rgb(")?.strip_suffix(')')?.split(',');
    let mut rgba = 0u32;
    for _ in 0..3 {
        let byte = rgb.next()?.trim();
        if !byte.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        rgba = rgba << 8 | u32::from(byte.parse::<u8>().ok()?);
    }
    rgb.next().is_none().then_some(rgba << 8 | 255)
}

struct Tag<'a> {
    name: String,
    attrs: &'a str,
    closing: bool,
    empty: bool,
}
impl Tag<'_> {
    // Only query named attributes. Event handlers and arbitrary CSS never
    // become block attributes. Quoted values can themselves contain '>'.
    fn attr(&self, key: &str) -> Option<String> {
        let mut s = self.attrs.trim_start();
        while !s.is_empty() {
            let end = s
                .find(|c: char| c.is_ascii_whitespace() || c == '=')
                .unwrap_or(s.len());
            let name = &s[..end];
            s = s[end..].trim_start();
            let mut value = "";
            if let Some(rest) = s.strip_prefix('=') {
                s = rest.trim_start();
                if s.starts_with(['\'', '"']) {
                    let q = s.as_bytes()[0] as char;
                    (value, s) = s[1..].split_once(q)?;
                } else {
                    let end = s.find(char::is_whitespace).unwrap_or(s.len());
                    (value, s) = s.split_at(end);
                }
                s = s.trim_start();
            }
            if name.eq_ignore_ascii_case(key) {
                return Some(decode(value));
            }
        }
        None
    }
    fn language(&self) -> Option<String> {
        self.attr("class")?
            .split_ascii_whitespace()
            .find_map(|c| c.strip_prefix("language-").map(String::from))
    }
}

enum Token<'a> {
    Text(&'a str),
    Tag(Tag<'a>),
}
struct Tokens<'a> {
    rest: &'a str,
}
impl Tokens<'_> {
    // Raw-text contents can contain arbitrary '<' and unmatched quotes. Do
    // not tokenize them as attributes or allow them to swallow the next tag.
    fn skip_raw(&mut self, name: &str) {
        for (at, _) in self.rest.match_indices("</") {
            let tail = &self.rest[at + 2..];
            if tail
                .get(..name.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(name))
                && let Some(rest) = tail[name.len()..].trim_start().strip_prefix('>')
            {
                self.rest = rest;
                return;
            }
        }
        self.rest = "";
    }
}
impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;
    fn next(&mut self) -> Option<Self::Item> {
        while !self.rest.is_empty() {
            let s = self.rest;
            if let Some(rest) = s.strip_prefix("<!--") {
                self.rest = rest.split_once("-->").map_or("", |(_, tail)| tail);
                continue;
            }
            if !s.starts_with('<') {
                let (text, tail) = s.split_at(s.find('<').unwrap_or(s.len()));
                self.rest = tail;
                return Some(Token::Text(text));
            }
            let inner = &s[1..];
            if !inner.starts_with(['!', '?'])
                && !inner
                    .trim_start_matches('/')
                    .starts_with(|c: char| c.is_ascii_alphabetic())
            {
                self.rest = inner;
                return Some(Token::Text("<"));
            }
            let mut quote = None;
            let Some(end) = inner.find(|c| {
                match quote {
                    Some(q) if c == q => quote = None,
                    None if matches!(c, '\'' | '"') => quote = Some(c),
                    None if c == '>' => return true,
                    _ => {}
                }
                false
            }) else {
                self.rest = "";
                return None;
            };
            self.rest = &inner[end + 1..];
            if inner.starts_with(['!', '?']) {
                continue;
            }
            let raw = inner[..end].trim_end();
            let empty = raw.strip_suffix('/').is_some_and(|before| {
                !before.contains('=')
                    || before.ends_with(['\'', '"'])
                    || before.ends_with(char::is_whitespace)
            });
            let body = if empty { &raw[..raw.len() - 1] } else { raw }.trim_start_matches('/');
            let (name, attrs) = body.split_at(body.find(char::is_whitespace).unwrap_or(body.len()));
            let name = name.to_ascii_lowercase();
            let closing = raw.starts_with('/');
            if !empty && !closing && matches!(name.as_str(), "script" | "style" | "iframe") {
                self.skip_raw(&name);
                continue;
            }
            return Some(Token::Tag(Tag {
                name,
                attrs,
                closing,
                empty,
            }));
        }
        None
    }
}

struct Open {
    name: String,
    scope: Scope,
    inline: bool,
}
fn close(
    stack: &mut Vec<Open>,
    index: usize,
    out: &mut Builder,
    lists: &mut Vec<Option<u32>>,
) -> Result<()> {
    while stack.len() > index {
        let tag = stack.pop().unwrap();
        if matches!(tag.name.as_str(), "ol" | "ul") {
            lists.pop();
        }
        if tag.inline {
            out.unmark(tag.scope)
        } else {
            out.end(tag.scope)?
        }
    }
    Ok(())
}
fn phrasing(tag: &Tag<'_>, out: &mut Builder) -> bool {
    match tag.name.as_str() {
        "strong" | "b" => out.mark(MarkKind::Bold),
        "em" | "i" => out.mark(MarkKind::Italic),
        "u" => out.mark(MarkKind::Underline),
        "s" | "del" | "strike" => out.mark(MarkKind::Strike),
        "code" => out.mark(MarkKind::Code),
        "a" => {
            if let Some(href) = tag.attr("href")
                && let Some(url) = safe_url(&href)
            {
                out.mark(MarkKind::Link(url.to_owned()))
            }
        }
        "span" => {
            if let Some(style) = tag.attr("style") {
                for decl in style.to_ascii_lowercase().split(';') {
                    if let Some((key, value)) = decl.split_once(':')
                        && let Some(c) = color(value.trim())
                    {
                        match key.trim() {
                            "color" => out.mark(MarkKind::TextColor(c)),
                            "background-color" => out.mark(MarkKind::Highlight(c)),
                            _ => {}
                        }
                    }
                }
            }
        }
        _ => return false,
    }
    true
}
/// Read an untrusted HTML fragment using a bounded document stack and an
/// iterative token stack. Only explicitly supported semantics are retained.
pub fn import_html(input: &str, limits: DecodeLimits) -> Result<Vec<Block>> {
    let mut out = Builder::new(input, limits)?;
    let mut stack: Vec<Open> = vec![];
    let mut lists = vec![];
    let mut skip: Option<(String, usize)> = None;
    let tokens = Tokens { rest: input };
    for token in tokens {
        let tag = match token {
            Token::Text(s) => {
                if skip.is_some()
                    || matches!(
                        out.kind(),
                        Some(BlockKind::Table { .. } | BlockKind::TableRow)
                    )
                {
                    continue;
                }
                out.html_text(&decode(s))?;
                continue;
            }
            Token::Tag(tag) => tag,
        };
        let name = tag.name.as_str();
        if let Some((skipped, depth)) = &mut skip {
            if name == skipped {
                if tag.closing {
                    *depth -= 1
                } else if !tag.empty {
                    *depth += 1
                }
                if *depth == 0 {
                    skip = None
                }
            }
            continue;
        }
        if matches!(
            name,
            "script"
                | "style"
                | "noscript"
                | "template"
                | "iframe"
                | "object"
                | "embed"
                | "svg"
                | "math"
                | "head"
        ) {
            if !tag.closing && !tag.empty && name != "embed" {
                skip = Some((tag.name, 1))
            }
            continue;
        }
        if tag.closing {
            if let Some(i) = stack.iter().rposition(|t| t.name == name) {
                close(&mut stack, i, &mut out, &mut lists)?
            }
            continue;
        }
        if out.kind().is_some_and(BlockKind::code) {
            if name == "code"
                && let Some(lang) = tag.language()
            {
                out.language(lang)
            }
            if name == "br" {
                out.text("\n")?
            }
            continue;
        }
        let grid = out.kind().is_some_and(BlockKind::grid);
        if grid && !matches!(name, "tr" | "td" | "th") && out.kind() != Some(&BlockKind::TableCell)
        {
            continue;
        }
        if name == "br" {
            out.text("\n")?;
            continue;
        }
        if name == "input"
            && tag
                .attr("type")
                .is_some_and(|s| s.eq_ignore_ascii_case("checkbox"))
        {
            out.task(tag.attr("checked").is_some());
            continue;
        }
        if matches!(name, "li" | "tr" | "td" | "th") {
            let (peers, parent) = match name {
                "li" => (["li", "li"], ["ul", "ol"]),
                "tr" => (["tr", "tr"], ["table", "table"]),
                _ => (["td", "th"], ["tr", "table"]),
            };
            if let Some(i) = stack.iter().rposition(|t| {
                peers.contains(&t.name.as_str()) || parent.contains(&t.name.as_str())
            }) && peers.contains(&stack[i].name.as_str())
            {
                close(&mut stack, i, &mut out, &mut lists)?
            }
        }
        let scope = out.scope();
        let inline = phrasing(&tag, &mut out);
        if !inline {
            match name {
                "tr" if grid => out.row()?,
                "th" | "td" if grid => out.cell()?,
                _ if grid => continue,
                "p" | "summary" => out.start(BlockKind::Paragraph)?,
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => out.start(BlockKind::Heading {
                    level: name.as_bytes()[1] - b'0',
                })?,
                "blockquote" => out.start(BlockKind::Quote)?,
                "ul" => lists.push(None),
                "ol" => lists.push(Some(
                    tag.attr("start")
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(1)
                        .clamp(1, u32::MAX as u64) as u32,
                )),
                "li" => {
                    let kind = lists.last_mut().map_or(BlockKind::BulletListItem, item);
                    out.start(kind)?;
                    if let Some(value) = tag.attr("data-checked") {
                        out.task(!value.eq_ignore_ascii_case("false") && value != "0")
                    }
                }
                "details" => out.start(BlockKind::Toggle {
                    collapsed: tag.attr("open").is_none(),
                })?,
                "aside" => out.start(BlockKind::Callout {
                    tone: tag.attr("data-callout-tone").unwrap_or_default(),
                    icon: tag.attr("data-callout-icon").unwrap_or_default(),
                })?,
                "pre" => out.start(BlockKind::CodeBlock {
                    language: tag.language().unwrap_or_default(),
                })?,
                "hr" => {
                    out.start(BlockKind::Divider)?;
                    out.end(scope)?;
                    continue;
                }
                "table" => out.start(BlockKind::Table { columns: vec![] })?,
                "div" | "section" | "article" | "main" | "header" | "footer" => {}
                _ => continue,
            }
        }
        stack.push(Open {
            name: tag.name,
            scope,
            inline,
        });
        if tag.empty {
            let i = stack.len() - 1;
            close(&mut stack, i, &mut out, &mut lists)?
        }
    }
    out.finish()
}

struct Html {
    text: String,
    limit: usize,
}
impl Write for Html {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        if s.len() > self.limit - self.text.len() {
            return Err(std::fmt::Error);
        }
        self.text.push_str(s);
        Ok(())
    }
}
struct Escaped<'a>(&'a str, bool);
impl std::fmt::Display for Escaped<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut start = 0;
        for (i, byte) in self.0.bytes().enumerate() {
            let entity = match byte {
                b'&' => "&amp;",
                b'<' => "&lt;",
                b'>' => "&gt;",
                b'"' => "&quot;",
                b'\'' => "&#39;",
                b'\n' if self.1 => "<br>",
                _ => continue,
            };
            f.write_str(&self.0[start..i])?;
            f.write_str(entity)?;
            start = i + 1;
        }
        f.write_str(&self.0[start..])
    }
}
fn inline(c: &InlineContent, out: &mut Html) -> std::fmt::Result {
    if c.len() > out.limit - out.text.len() {
        return Err(std::fmt::Error);
    }
    let mut result = Ok(());
    runs(c, false, |run| {
        if result.is_err() {
            return;
        }
        result = render_run(run, out);
    });
    result
}
fn render_run(run: Run<'_>, out: &mut Html) -> std::fmt::Result {
    let span = match run {
        Run::Text(s) => {
            return write!(out, "{}", Escaped(s, true));
        }
        Run::Open(s) | Run::Close(s) => s,
    };
    let open = matches!(run, Run::Open(_));
    let tag = match &span.mark {
        MarkKind::Bold => "strong",
        MarkKind::Italic => "em",
        MarkKind::Code => "code",
        MarkKind::Underline => "u",
        MarkKind::Strike => "s",
        MarkKind::TextColor(rgba) | MarkKind::Highlight(rgba) => {
            if open {
                let key = if matches!(span.mark, MarkKind::Highlight(_)) {
                    "background-color"
                } else {
                    "color"
                };
                write!(out, "<span style=\"{key}:#{rgba:08x}\">")?;
                return Ok(());
            }
            "span"
        }
        MarkKind::Link(url) => {
            let Some(url) = safe_url(url) else {
                return Ok(());
            };
            if open {
                write!(out, "<a href=\"{}\">", Escaped(url, false))?;
                return Ok(());
            }
            "a"
        }
    };
    if open {
        write!(out, "<{tag}>")?
    } else {
        write!(out, "</{tag}>")?
    }
    Ok(())
}
/// Render a validated flow as an escaped HTML fragment.
pub fn export_blocks_html(blocks: &[Block]) -> String {
    let mut out = Html {
        text: String::new(),
        limit: usize::MAX,
    };
    render_blocks(blocks, &mut out).unwrap();
    out.text
}
fn render_blocks(blocks: &[Block], out: &mut Html) -> std::fmt::Result {
    let mut work: Vec<_> = blocks.iter().rev().map(|b| (b, false)).collect();
    while let Some((b, end)) = work.pop() {
        let (open, close) = match &b.kind {
            BlockKind::Paragraph => ("<p>", "</p>"),
            BlockKind::Heading { level } => {
                if end {
                    write!(out, "</h{level}>")?
                } else {
                    write!(out, "<h{level}>")?
                }
                ("", "")
            }
            BlockKind::Quote => ("<blockquote><p>", "</blockquote>"),
            BlockKind::BulletListItem => ("<ul><li>", "</li></ul>"),
            BlockKind::OrderedListItem { start } => {
                if !end {
                    write!(out, "<ol start=\"{start}\"><li>")?
                }
                ("", "</li></ol>")
            }
            BlockKind::TaskListItem { checked } => {
                if !end {
                    write!(out, "<ul><li data-checked=\"{checked}\">")?
                }
                ("", "</li></ul>")
            }
            BlockKind::Toggle { collapsed } => (
                if *collapsed {
                    "<details><summary>"
                } else {
                    "<details open><summary>"
                },
                "</details>",
            ),
            BlockKind::Callout { tone, icon } => {
                if !end {
                    write!(
                        out,
                        "<aside data-callout-tone=\"{}\" data-callout-icon=\"{}\"><p>",
                        Escaped(tone, false),
                        Escaped(icon, false)
                    )?
                }
                ("", "</aside>")
            }
            BlockKind::CodeBlock { language } => {
                if b.content.len() > out.limit - out.text.len() {
                    return Err(std::fmt::Error);
                }
                write!(
                    out,
                    "<pre><code class=\"language-{}\">{}</code></pre>",
                    Escaped(language, false),
                    Escaped(&b.content.text(), false)
                )?;
                continue;
            }
            BlockKind::Divider => {
                out.write_str("<hr>")?;
                continue;
            }
            BlockKind::CustomHostBlock { .. } => {
                out.write_str("<p>�</p>")?;
                continue;
            }
            BlockKind::Table { .. } => ("<table><tbody>", "</tbody></table>"),
            BlockKind::TableRow => ("<tr>", "</tr>"),
            BlockKind::TableCell => ("<td>", "</td>"),
        };
        if end {
            out.write_str(close)?;
            continue;
        }
        out.write_str(open)?;
        inline(&b.content, out)?;
        match b.kind {
            BlockKind::Toggle { .. } => out.write_str("</summary>")?,
            BlockKind::Quote | BlockKind::Callout { .. } => out.write_str("</p>")?,
            _ => {}
        }
        work.push((b, true));
        work.extend(b.children.iter().rev().map(|child| (child, false)));
    }
    Ok(())
}
/// Render the entire structural document to HTML.
pub fn export_html(doc: &DocState) -> String {
    export_blocks_html(&doc.export_blocks())
}
impl DocSlice {
    /// Render a rich fragment without host object payloads.
    pub fn to_html(&self) -> String {
        self.to_html_bounded(usize::MAX).unwrap()
    }
    /// Stop before an escaped fragment would exceed the byte budget.
    pub fn to_html_bounded(&self, max_bytes: usize) -> Option<String> {
        let mut out = Html {
            text: String::new(),
            limit: max_bytes,
        };
        match self {
            Self::Inline(c) => inline(c, &mut out),
            Self::Blocks(b) | Self::Fragment(b, _) => render_blocks(b, &mut out),
        }
        .ok()?;
        Some(out.text)
    }
    /// Import a single paragraph as an inline slice and other flows as blocks.
    pub fn from_html(input: &str, limits: DecodeLimits) -> Result<Self> {
        import_html(input, limits).map(Self::imported)
    }
}
