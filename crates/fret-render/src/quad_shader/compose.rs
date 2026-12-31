//! Parse shader declarations and link the selected imports and feature guards.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use super::{
    FRAME_SHADER_PRELUDE, QUAD_SHADER_PRELUDE, ShaderComposeError, ShaderComposer,
    ShaderFeatureFlags, ShaderModuleSource,
};

const PRELUDE_MODULE: &str = "fret::prelude";
const FRAME_MODULE: &str = "fret::frame";

fn is_prelude(path: &str) -> bool {
    matches!(path, PRELUDE_MODULE | FRAME_MODULE)
}

impl<'a> ShaderComposer<'a> {
    /// Creates a composer over the caller's module sources.
    pub const fn new(modules: &'a [ShaderModuleSource<'a>]) -> Self {
        Self { modules }
    }

    /// Resolves imports and feature guards for `entry` and returns the resulting WGSL.
    pub fn compose(
        &self,
        entry: &str,
        features: ShaderFeatureFlags<'_>,
    ) -> Result<String, ShaderComposeError> {
        self.compose_source(entry, features, true, QUAD_SHADER_PRELUDE)
    }

    pub(super) fn compose_source(
        &self,
        entry: &str,
        features: ShaderFeatureFlags<'_>,
        emit_preludes: bool,
        prelude: &'static str,
    ) -> Result<String, ShaderComposeError> {
        let mut sources = BTreeMap::from([
            (PRELUDE_MODULE, prelude),
            (FRAME_MODULE, FRAME_SHADER_PRELUDE),
        ]);
        for module in self.modules {
            if sources.insert(module.path, module.source).is_some() {
                return Err(ShaderComposeError::DuplicateModule {
                    module: module.path.into(),
                });
            }
        }
        let mut linker = ShaderLinker {
            sources,
            features,
            ..ShaderLinker::default()
        };
        let entry = linker.load(entry)?;
        if !emit_preludes && linker.modules.contains_key(FRAME_MODULE) {
            return Err(ShaderComposeError::Syntax {
                module: FRAME_MODULE.into(),
                offset: 0,
                expected: "fret::prelude for custom materials",
            });
        }
        linker.emit(entry, emit_preludes)
    }
}

#[derive(Debug, Default)]
struct ShaderLinker<'a, 'features> {
    sources: BTreeMap<&'a str, &'a str>,
    features: ShaderFeatureFlags<'features>,
    visiting: Vec<&'a str>,
    order: Vec<&'a str>,
    modules: BTreeMap<&'a str, ParsedShader<'a>>,
    requested: BTreeMap<&'a str, BTreeSet<usize>>,
}

impl<'a> ShaderLinker<'a, '_> {
    fn load(&mut self, path: &str) -> Result<&'a str, ShaderComposeError> {
        let Some((&path, &source)) = self.sources.get_key_value(path) else {
            return Err(ShaderComposeError::MissingModule {
                module: path.into(),
            });
        };
        if self.modules.contains_key(path) {
            return Ok(path);
        }
        if let Some(start) = self.visiting.iter().position(|&active| active == path) {
            return Err(ShaderComposeError::ImportCycle {
                chain: self.visiting[start..]
                    .iter()
                    .copied()
                    .chain([path])
                    .map(str::to_owned)
                    .collect(),
            });
        }
        self.visiting.push(path);
        let module = ShaderParser::new(path, source)?.parse(self.features)?;
        for import in &module.imports {
            let dependency = self.load(&import.path)?;
            let requested = self.requested.entry(dependency).or_default();
            for &symbol in &import.symbols {
                let Some(&index) = self.modules[dependency].symbols.get(symbol) else {
                    return Err(ShaderComposeError::MissingSymbol {
                        module: dependency.into(),
                        symbol: symbol.into(),
                    });
                };
                requested.insert(index);
            }
        }
        self.visiting.pop();
        self.order.push(path);
        self.modules.insert(path, module);
        Ok(path)
    }

    fn emit(mut self, entry: &str, emit_preludes: bool) -> Result<String, ShaderComposeError> {
        let mut output = String::new();
        let mut body = String::new();
        let mut seen_directives = BTreeSet::new();
        let mut seen_symbols = BTreeMap::new();
        for path in self.order {
            let module = &self.modules[path];
            let selected = if path == entry || is_prelude(path) {
                (0..module.items.len()).collect()
            } else {
                module.dependencies(self.requested.remove(path).unwrap_or_default())
            };
            for index in selected {
                let item = &module.items[index];
                if let Some(symbol) = item.symbol
                    && let Some(first) = seen_symbols.insert(symbol, path)
                {
                    return Err(ShaderComposeError::DuplicateSymbol {
                        symbol: symbol.into(),
                        first: first.into(),
                        second: path.into(),
                    });
                }
                if !emit_preludes && is_prelude(path) {
                    continue;
                }
                let tokens = &module.tokens[item.tokens.clone()];
                let source =
                    &module.source[tokens[0].offset..tokens.last().expect("nonempty item").end()];
                if item.directive {
                    if seen_directives
                        .insert(tokens.iter().map(|token| token.text).collect::<Vec<_>>())
                    {
                        output.push_str(source);
                        output.push('\n');
                    }
                } else {
                    body.push_str(source);
                    body.push('\n');
                }
            }
        }
        output.push_str(&body);
        Ok(output)
    }
}

#[derive(Debug)]
struct ShaderImport<'a> {
    path: String,
    symbols: Vec<&'a str>,
}

#[derive(Debug)]
pub(super) struct ShaderItem<'a> {
    pub(super) symbol: Option<&'a str>,
    pub(super) directive: bool,
    pub(super) tokens: Range<usize>,
}

#[derive(Debug)]
struct ParsedShader<'a> {
    source: &'a str,
    tokens: Vec<ShaderToken<'a>>,
    imports: Vec<ShaderImport<'a>>,
    items: Vec<ShaderItem<'a>>,
    symbols: BTreeMap<&'a str, usize>,
}

impl ParsedShader<'_> {
    fn dependencies(&self, mut selected: BTreeSet<usize>) -> BTreeSet<usize> {
        selected.extend(
            self.items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| item.symbol.is_none().then_some(index)),
        );
        let mut pending: Vec<_> = selected.iter().copied().collect();
        while let Some(index) = pending.pop() {
            for token in &self.tokens[self.items[index].tokens.clone()] {
                if let Some(&referenced) = self.symbols.get(token.text)
                    && selected.insert(referenced)
                {
                    pending.push(referenced);
                }
            }
        }
        selected
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ShaderToken<'a> {
    pub(super) text: &'a str,
    pub(super) offset: usize,
}

impl ShaderToken<'_> {
    pub(super) fn end(self) -> usize {
        self.offset + self.text.len()
    }
}

pub(super) struct ShaderParser<'a> {
    path: &'a str,
    source: &'a str,
    pub(super) tokens: Vec<ShaderToken<'a>>,
    pub(super) cursor: usize,
}

impl<'a> ShaderParser<'a> {
    pub(super) fn new(path: &'a str, source: &'a str) -> Result<Self, ShaderComposeError> {
        let mut tokens = Vec::new();
        let mut rest = source;
        while !rest.is_empty() {
            rest = rest.trim_start_matches(shader_whitespace);
            let offset = source.len() - rest.len();
            let Some(first) = rest.chars().next() else {
                break;
            };
            if rest.starts_with("//") {
                rest = rest.find(shader_line_break).map_or("", |end| &rest[end..]);
                continue;
            }
            if let Some(tail) = rest.strip_prefix("/*") {
                let mut depth = 1_usize;
                rest = tail;
                while depth > 0 {
                    let Some(index) = rest.find(['/', '*']) else {
                        return Err(ShaderComposeError::Syntax {
                            module: path.into(),
                            offset,
                            expected: "closing block comment",
                        });
                    };
                    rest = &rest[index..];
                    if let Some(tail) = rest.strip_prefix("/*") {
                        depth += 1;
                        rest = tail;
                    } else if let Some(tail) = rest.strip_prefix("*/") {
                        depth -= 1;
                        rest = tail;
                    } else {
                        rest = &rest[1..];
                    }
                }
                continue;
            }
            let len = if matches!(first, '"' | '\'') {
                let mut escaped = false;
                rest.char_indices()
                    .skip(1)
                    .find_map(|(index, ch)| {
                        let closes = ch == first && !escaped;
                        escaped = ch == '\\' && !escaped;
                        closes.then_some(index + ch.len_utf8())
                    })
                    .ok_or_else(|| ShaderComposeError::Syntax {
                        module: path.into(),
                        offset,
                        expected: "closing quote",
                    })?
            } else if rest.starts_with("::") {
                2
            } else if shader_identifier_start(first) || first.is_ascii_digit() {
                rest.find(|ch: char| !shader_identifier_start(ch) && !ch.is_ascii_digit())
                    .unwrap_or(rest.len())
            } else {
                first.len_utf8()
            };
            let (text, tail) = rest.split_at(len);
            tokens.push(ShaderToken { text, offset });
            rest = tail;
        }
        Ok(Self {
            path,
            source,
            tokens,
            cursor: 0,
        })
    }

    fn parse(
        mut self,
        features: ShaderFeatureFlags<'_>,
    ) -> Result<ParsedShader<'a>, ShaderComposeError> {
        let mut imports = Vec::new();
        let mut items = Vec::new();
        let mut symbols = BTreeMap::new();
        let mut scopes = Vec::new();
        let mut enabled = true;
        while self.peek().is_some() {
            if self.take("}") {
                enabled = scopes
                    .pop()
                    .ok_or_else(|| self.error("module declaration"))?;
                continue;
            }
            let mut include = enabled;
            let mut guarded = false;
            while self.peek() == Some("@")
                && self
                    .tokens
                    .get(self.cursor + 1)
                    .is_some_and(|token| token.text == "if")
            {
                self.cursor += 2;
                self.expect("(")?;
                let negate = self.take("!");
                let feature = self.identifier()?;
                self.expect(")")?;
                include &= features.enabled.contains(&feature) != negate;
                guarded = true;
            }
            if guarded && self.take("{") {
                scopes.push(enabled);
                enabled = include;
                continue;
            }
            if self.take("import") {
                let import = self.import()?;
                if include {
                    imports.push(import);
                }
            } else if !self.take(";") {
                let item = self.item()?;
                if include {
                    if let Some(symbol) = item.symbol
                        && symbols.insert(symbol, items.len()).is_some()
                    {
                        return Err(ShaderComposeError::DuplicateSymbol {
                            symbol: symbol.into(),
                            first: self.path.into(),
                            second: self.path.into(),
                        });
                    }
                    items.push(item);
                }
            }
        }
        if !scopes.is_empty() {
            return Err(self.error("}"));
        }
        Ok(ParsedShader {
            source: self.source,
            tokens: self.tokens,
            imports,
            items,
            symbols,
        })
    }

    fn import(&mut self) -> Result<ShaderImport<'a>, ShaderComposeError> {
        let mut path = self.identifier()?.to_owned();
        let mut symbols = Vec::new();
        while self.take("::") {
            if self.take("{") {
                loop {
                    symbols.push(self.identifier()?);
                    if self.take("}") {
                        break;
                    }
                    self.expect(",")?;
                    if self.take("}") {
                        break;
                    }
                }
                break;
            }
            path.push_str("::");
            path.push_str(self.identifier()?);
        }
        if symbols.is_empty() && !is_prelude(&path) {
            return Err(self.error("::{symbol, ...}"));
        }
        self.expect(";")?;
        Ok(ShaderImport { path, symbols })
    }

    fn item(&mut self) -> Result<ShaderItem<'a>, ShaderComposeError> {
        let start = self.cursor;
        while self.take("@") {
            self.attribute()?;
        }
        self.declaration(start)
    }

    pub(super) fn attribute(&mut self) -> Result<(&'a str, Range<usize>), ShaderComposeError> {
        let name = self.identifier()?;
        let args = if self.take("(") {
            let start = self.cursor;
            self.close_group("(", ")")?;
            start..self.cursor - 1
        } else {
            self.cursor..self.cursor
        };
        Ok((name, args))
    }

    pub(super) fn declaration(
        &mut self,
        start: usize,
    ) -> Result<ShaderItem<'a>, ShaderComposeError> {
        let kind = self.identifier()?;
        let directive = matches!(kind, "enable" | "requires" | "diagnostic");
        let symbol = match kind {
            "var" => {
                if self.take("<") {
                    self.close_group("<", ">")?;
                }
                Some(self.identifier()?)
            }
            "fn" | "struct" | "const" | "override" | "alias" => Some(self.identifier()?),
            "const_assert" | "enable" | "requires" | "diagnostic" => None,
            _ => return Err(self.error("WGSL module declaration")),
        };
        if matches!(kind, "fn" | "struct") {
            self.until("{")?;
            self.close_group("{", "}")?;
        } else {
            self.until(";")?;
        }
        Ok(ShaderItem {
            symbol,
            directive,
            tokens: start..self.cursor,
        })
    }

    fn close_group(&mut self, open: &str, close: &'static str) -> Result<(), ShaderComposeError> {
        let mut depth = 1_usize;
        while depth > 0 {
            match self.peek() {
                Some(token) if token == open => depth += 1,
                Some(token) if token == close => depth -= 1,
                Some(_) => {}
                None => return Err(self.error(close)),
            }
            self.cursor += 1;
        }
        Ok(())
    }

    fn until(&mut self, end: &'static str) -> Result<(), ShaderComposeError> {
        while !self.take(end) {
            if matches!(self.peek(), None | Some("}")) {
                return Err(self.error(end));
            }
            self.cursor += 1;
        }
        Ok(())
    }

    fn identifier(&mut self) -> Result<&'a str, ShaderComposeError> {
        let name = self
            .peek()
            .filter(|token| token.starts_with(shader_identifier_start))
            .ok_or_else(|| self.error("identifier"))?;
        self.cursor += 1;
        Ok(name)
    }

    fn expect(&mut self, text: &'static str) -> Result<(), ShaderComposeError> {
        self.take(text)
            .then_some(())
            .ok_or_else(|| self.error(text))
    }

    pub(super) fn peek(&self) -> Option<&'a str> {
        self.tokens.get(self.cursor).map(|token| token.text)
    }

    pub(super) fn take(&mut self, text: &str) -> bool {
        if self.peek() == Some(text) {
            self.cursor += 1;
            true
        } else {
            false
        }
    }

    fn error(&self, expected: &'static str) -> ShaderComposeError {
        ShaderComposeError::Syntax {
            module: self.path.into(),
            offset: self
                .tokens
                .get(self.cursor)
                .map_or(self.source.len(), |token| token.offset),
            expected,
        }
    }
}

pub(super) fn shader_identifier_start(ch: char) -> bool {
    ch == '_' || ch.is_ascii_alphabetic() || !ch.is_ascii() && !shader_whitespace(ch)
}

fn shader_line_break(ch: char) -> bool {
    matches!(ch, '\n'..='\r' | '\u{0085}' | '\u{2028}' | '\u{2029}')
}

fn shader_whitespace(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\u{200e}' | '\u{200f}') || shader_line_break(ch)
}
