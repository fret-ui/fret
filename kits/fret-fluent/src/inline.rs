use std::fmt;

use fret_data::i18n::LocalizedPart;
use smol_str::SmolStr;

pub(crate) mod resolver;

pub(crate) struct Parts<'a> {
    pub(crate) names: &'a [SmolStr],
    pub(crate) out: &'a mut Vec<LocalizedPart>,
    pub(crate) text: &'a mut String,
}

impl Parts<'_> {
    pub(crate) fn flush(&mut self) {
        if !self.text.is_empty() {
            self.out
                .push(LocalizedPart::Text(SmolStr::new(&*self.text)));
            self.text.clear();
        }
    }

    pub(crate) fn slot(&mut self, name: &str) -> bool {
        let Some(slot) = self
            .names
            .iter()
            .find(|candidate| candidate.as_str() == name)
        else {
            return false;
        };
        let slot = slot.clone();
        self.flush();
        self.out.push(LocalizedPart::Inline(slot));
        true
    }

    pub(crate) fn chunk(&mut self, chunk: Chunk<'_>) -> fmt::Result {
        match chunk {
            Chunk::Text(text) => self.text.push_str(text),
            Chunk::Slot { name, .. } if !self.slot(name) => return Err(fmt::Error),
            Chunk::Slot { .. } => {}
        }
        Ok(())
    }
}

pub(crate) enum Chunk<'a> {
    Text(&'a str),
    Slot {
        opening: &'a str,
        name: &'a str,
        self_closing: bool,
    },
}

// Match the canonical catalog compiler's inline nesting limit.
#[derive(Default)]
pub(crate) struct Markup<'a> {
    tags: [&'a str; 16],
    depth: usize,
}

impl<'a> Markup<'a> {
    pub(crate) fn visible(&self) -> bool {
        self.depth == 0
    }

    pub(crate) fn finish(&self) -> fmt::Result {
        self.visible().then_some(()).ok_or(fmt::Error)
    }

    pub(crate) fn write(
        &mut self,
        mut text: &'a str,
        mut emit: impl FnMut(Chunk<'a>) -> fmt::Result,
    ) -> fmt::Result {
        while let Some(start) = text.find('<') {
            if self.visible() {
                emit(Chunk::Text(&text[..start]))?;
            }
            let rest = &text[start + 1..];
            let end = rest
                .find(['<', '>', '{', '}', '\r', '\n'])
                .unwrap_or(rest.len());
            let (head, tail) = rest.split_at(end);
            let tag_like = tail.starts_with('>')
                && (head.starts_with(['/', '!', '?']) || identifier_prefix(head).is_some());
            if !tag_like && !head.contains("data-l10n-name") {
                if self.visible() {
                    emit(Chunk::Text("<"))?;
                }
                text = rest;
                continue;
            }
            text = tail.strip_prefix('>').ok_or(fmt::Error)?;
            if let Some(close) = head.strip_prefix('/') {
                let (tag, tail) = identifier_prefix(close).ok_or(fmt::Error)?;
                let depth = self.depth.checked_sub(1).ok_or(fmt::Error)?;
                if !horizontal(tail).is_empty() || self.tags[depth] != tag {
                    return Err(fmt::Error);
                }
                self.depth = depth;
            } else {
                let (tag, name, self_closing) = opening_tag(head).ok_or(fmt::Error)?;
                if self.visible() {
                    emit(Chunk::Slot {
                        opening: head,
                        name,
                        self_closing,
                    })?;
                }
                if !self_closing {
                    *self.tags.get_mut(self.depth).ok_or(fmt::Error)? = tag;
                    self.depth += 1;
                }
            }
        }
        if self.visible() {
            emit(Chunk::Text(text))?;
        }
        Ok(())
    }
}

fn identifier_prefix(text: &str) -> Option<(&str, &str)> {
    if !text.as_bytes().first()?.is_ascii_alphabetic() {
        return None;
    }
    let len = text
        .bytes()
        .take_while(|&byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
        .count();
    Some(text.split_at(len))
}

fn horizontal(text: &str) -> &str {
    text.trim_start_matches([' ', '\t'])
}

fn opening_tag(head: &str) -> Option<(&str, &str, bool)> {
    let (tag, tail) = identifier_prefix(head)?;
    let attr = horizontal(tail);
    if attr.len() == tail.len() {
        return None;
    }
    let name = horizontal(horizontal(attr.strip_prefix("data-l10n-name")?).strip_prefix('=')?);
    let quote = name.chars().next().filter(|&c| matches!(c, '\'' | '"'))?;
    let (name, tail) = name.strip_prefix(quote)?.split_once(quote)?;
    if !identifier_prefix(name)?.1.is_empty() {
        return None;
    }
    let self_closing = match horizontal(tail) {
        "" => false,
        "/" => true,
        _ => return None,
    };
    Some((tag, name, self_closing))
}
