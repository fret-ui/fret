//! Resolve material types and track payload access, call reachability and statement cost.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    MAX_PAYLOAD_BYTES, MaterialAdmissionError, MaterialAdmissionPolicy, MaterialAliases,
    PAYLOAD_SLOT_BYTES, PAYLOAD_WORD_BYTES, ParsedMaterialItem, ShaderToken, check_payload_extent,
    find_matching_delimiter, find_type_end, shader_identifier_start, shader_u32, trim_token_comma,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BindingKind<'a> {
    Instance,
    InstanceArray,
    PayloadArray,
    Struct(&'a str),
    Other,
}

pub(super) struct MaterialTypeEnv<'a, 'b> {
    aliases: &'b MaterialAliases<'a, 'b>,
    struct_names: BTreeSet<&'a str>,
    struct_fields: BTreeMap<&'a str, BTreeMap<&'a str, BindingKind<'a>>>,
    instance_returning_fns: BTreeSet<&'a str>,
    module_bindings: BTreeMap<&'a str, BindingKind<'a>>,
}

impl<'a, 'b> MaterialTypeEnv<'a, 'b> {
    pub(super) fn collect(
        all_tokens: &[ShaderToken<'a>],
        items: &[ParsedMaterialItem<'a>],
        aliases: &'b MaterialAliases<'a, 'b>,
    ) -> Self {
        let mut struct_names = BTreeSet::new();
        for item in items {
            let tokens = &all_tokens[item.tokens.clone()];
            if tokens.first().is_some_and(|t| t.text == "struct")
                && let Some(name) = item.symbol
            {
                struct_names.insert(name);
            }
        }
        let mut struct_fields: BTreeMap<&'a str, BTreeMap<&'a str, BindingKind<'a>>> =
            BTreeMap::new();
        let mut instance_returning_fns = BTreeSet::from(["fret_material_instance"]);
        let mut module_bindings = BTreeMap::from([
            ("fret_instances", BindingKind::InstanceArray),
            ("fret_material_instances", BindingKind::InstanceArray),
        ]);
        for item in items {
            let tokens = &all_tokens[item.tokens.clone()];
            let Some(kind) = tokens.first().map(|t| t.text) else {
                continue;
            };
            match kind {
                "struct" => {
                    let Some(struct_name) = item.symbol else {
                        continue;
                    };
                    let Some(open) = tokens.iter().position(|t| t.text == "{") else {
                        continue;
                    };
                    let Some(close) = find_matching_delimiter(tokens, open, "{", "}") else {
                        continue;
                    };
                    let fields = struct_fields.entry(struct_name).or_default();
                    for member in split_top_level_commas(&tokens[open + 1..close]) {
                        let member = strip_leading_attributes(member);
                        if let Some(colon) = member.iter().position(|t| t.text == ":")
                            && colon == 1
                        {
                            let field_kind =
                                classify_type(&member[colon + 1..], aliases, &struct_names);
                            fields.insert(member[0].text, field_kind);
                        }
                    }
                }
                "fn" => {
                    let Some(fn_name) = item.symbol else {
                        continue;
                    };
                    let Some(body_start) = tokens.iter().position(|t| t.text == "{") else {
                        continue;
                    };
                    let header = &tokens[..body_start];
                    if let Some(arrow) = header
                        .windows(2)
                        .position(|pair| pair[0].text == "-" && pair[1].text == ">")
                    {
                        let ret_tokens = strip_leading_attributes(&header[arrow + 2..]);
                        if classify_type(ret_tokens, aliases, &struct_names)
                            == BindingKind::Instance
                        {
                            instance_returning_fns.insert(fn_name);
                        }
                    }
                }
                "var" | "const" | "override" => {
                    let Some(name) = item.symbol else {
                        continue;
                    };
                    let mut cur = 1;
                    if kind == "var"
                        && tokens.get(cur).is_some_and(|t| t.text == "<")
                        && let Some(close) = find_matching_delimiter(tokens, cur, "<", ">")
                    {
                        cur = close + 1;
                    }
                    // Skip the variable identifier.
                    cur += 1;
                    if tokens.get(cur).is_some_and(|t| t.text == ":") {
                        let end = find_type_end(tokens, cur + 1);
                        let binding = classify_type(&tokens[cur + 1..end], aliases, &struct_names);
                        module_bindings.insert(name, binding);
                    }
                }
                _ => {}
            }
        }
        Self {
            aliases,
            struct_names,
            struct_fields,
            instance_returning_fns,
            module_bindings,
        }
    }

    fn classify_type(&self, tokens: &[ShaderToken<'a>]) -> BindingKind<'a> {
        classify_type(tokens, self.aliases, &self.struct_names)
    }
}

fn resolve_alias<'a>(mut name: &'a str, aliases: &MaterialAliases<'a, '_>) -> &'a str {
    for _ in 0..aliases.len() {
        let Some(&next) = aliases.get(name) else {
            break;
        };
        name = next[0].text;
    }
    name
}

fn strip_leading_attributes<'a, 'b>(mut tokens: &'b [ShaderToken<'a>]) -> &'b [ShaderToken<'a>] {
    while let Some(first) = tokens.first() {
        if first.text != "@" {
            break;
        }
        let mut next = 2;
        if tokens.get(next).is_some_and(|t| t.text == "(")
            && let Some(close) = find_matching_delimiter(tokens, next, "(", ")")
        {
            next = close + 1;
        }
        if next > tokens.len() {
            break;
        }
        tokens = &tokens[next..];
    }
    tokens
}

fn find_matching_delimiter_backward(
    tokens: &[ShaderToken<'_>],
    close_idx: usize,
    open: &str,
    close: &str,
) -> Option<usize> {
    let mut depth = 0_usize;
    for idx in (0..=close_idx).rev() {
        let text = tokens[idx].text;
        if text == close {
            depth += 1;
        } else if text == open {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn split_top_level_commas<'a, 'b>(tokens: &'b [ShaderToken<'a>]) -> Vec<&'b [ShaderToken<'a>]> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut paren = 0_usize;
    let mut angle = 0_usize;
    let mut bracket = 0_usize;
    let mut brace = 0_usize;
    for (idx, token) in tokens.iter().enumerate() {
        match token.text {
            "(" => paren += 1,
            ")" => paren = paren.saturating_sub(1),
            "<" => angle += 1,
            ">" => angle = angle.saturating_sub(1),
            "[" => bracket += 1,
            "]" => bracket = bracket.saturating_sub(1),
            "{" => brace += 1,
            "}" => brace = brace.saturating_sub(1),
            "," if paren == 0 && angle == 0 && bracket == 0 && brace == 0 => {
                if start < idx {
                    parts.push(&tokens[start..idx]);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    if start < tokens.len() {
        parts.push(&tokens[start..]);
    }
    parts
}

fn find_expr_end(tokens: &[ShaderToken<'_>], start: usize) -> usize {
    let mut paren = 0_usize;
    let mut bracket = 0_usize;
    let mut brace = 0_usize;
    for (idx, token) in tokens.iter().enumerate().skip(start) {
        match token.text {
            "(" => paren += 1,
            ")" if paren == 0 && bracket == 0 && brace == 0 => return idx,
            ")" => paren = paren.saturating_sub(1),
            "[" => bracket += 1,
            "]" => bracket = bracket.saturating_sub(1),
            "{" => brace += 1,
            "}" if paren == 0 && bracket == 0 && brace == 0 => return idx,
            "}" => brace = brace.saturating_sub(1),
            ";" if paren == 0 && bracket == 0 && brace == 0 => return idx,
            _ => {}
        }
    }
    tokens.len()
}

fn classify_type<'a>(
    tokens: &[ShaderToken<'a>],
    aliases: &MaterialAliases<'a, '_>,
    struct_names: &BTreeSet<&'a str>,
) -> BindingKind<'a> {
    let tokens = strip_leading_attributes(tokens);
    let Some(head) = tokens.first() else {
        return BindingKind::Other;
    };
    let resolved = resolve_alias(head.text, aliases);
    if resolved == "FretMaterialInstance" {
        return BindingKind::Instance;
    }
    if resolved == "ptr"
        && tokens.get(1).is_some_and(|t| t.text == "<")
        && let Some(close) = find_matching_delimiter(tokens, 1, "<", ">")
    {
        let args = split_top_level_commas(&tokens[2..close]);
        if let Some(pointee) = args.get(1) {
            return classify_type(pointee, aliases, struct_names);
        }
    }
    if resolved == "array"
        && tokens.get(1).is_some_and(|t| t.text == "<")
        && let Some(close) = find_matching_delimiter(tokens, 1, "<", ">")
    {
        let args = split_top_level_commas(&tokens[2..close]);
        if let Some(elem) = args.first()
            && classify_type(elem, aliases, struct_names) == BindingKind::Instance
        {
            return BindingKind::InstanceArray;
        }
        return BindingKind::Other;
    }
    if struct_names.contains(resolved) {
        return BindingKind::Struct(resolved);
    }
    BindingKind::Other
}

fn lookup_binding<'a>(
    scopes: &[BTreeMap<&'a str, BindingKind<'a>>],
    name: &str,
) -> BindingKind<'a> {
    for scope in scopes.iter().rev() {
        if let Some(&kind) = scope.get(name) {
            return kind;
        }
    }
    BindingKind::Other
}

fn classify_expr<'a>(
    mut expr: &[ShaderToken<'a>],
    scopes: &[BTreeMap<&'a str, BindingKind<'a>>],
    env: &MaterialTypeEnv<'a, '_>,
) -> BindingKind<'a> {
    loop {
        if let [open, inside @ .., close] = expr
            && open.text == "("
            && close.text == ")"
            && find_matching_delimiter(expr, 0, "(", ")") == Some(expr.len() - 1)
        {
            expr = inside;
            continue;
        }
        if let [prefix, rest @ ..] = expr
            && matches!(prefix.text, "*" | "&")
        {
            expr = rest;
            continue;
        }
        break;
    }
    if expr.is_empty() {
        return BindingKind::Other;
    }
    if let [ident] = expr {
        return lookup_binding(scopes, ident.text);
    }
    let last = expr.len() - 1;
    if expr[last].text == "]"
        && let Some(open) = find_matching_delimiter_backward(expr, last, "[", "]")
        && open > 0
    {
        return match classify_expr(&expr[..open], scopes, env) {
            BindingKind::InstanceArray => BindingKind::Instance,
            _ => BindingKind::Other,
        };
    }
    if expr[last].text == ")"
        && let Some(open) = find_matching_delimiter_backward(expr, last, "(", ")")
        && open == 1
    {
        let callee = expr[0].text;
        if env.instance_returning_fns.contains(callee) {
            return BindingKind::Instance;
        }
        let resolved = resolve_alias(callee, env.aliases);
        if resolved == "FretMaterialInstance" {
            return BindingKind::Instance;
        }
        if env.struct_names.contains(resolved) {
            return BindingKind::Struct(resolved);
        }
        return BindingKind::Other;
    }
    if expr.len() >= 3 && expr[last - 1].text == "." {
        let field = expr[last].text;
        return match classify_expr(&expr[..last - 1], scopes, env) {
            BindingKind::Instance if field == "payload" => BindingKind::PayloadArray,
            BindingKind::Struct(struct_name) => env
                .struct_fields
                .get(struct_name)
                .and_then(|fields| fields.get(field))
                .copied()
                .unwrap_or(BindingKind::Other),
            _ => BindingKind::Other,
        };
    }
    BindingKind::Other
}

fn is_receiver_ident(text: &str) -> bool {
    text.starts_with(shader_identifier_start)
        && !matches!(
            text,
            "return"
                | "let"
                | "var"
                | "const"
                | "if"
                | "else"
                | "while"
                | "for"
                | "switch"
                | "case"
                | "default"
                | "break"
                | "continue"
                | "loop"
                | "discard"
        )
}

fn receiver_before_dot<'a, 'b>(
    tokens: &'b [ShaderToken<'a>],
    dot_idx: usize,
) -> &'b [ShaderToken<'a>] {
    let mut start = dot_idx;
    loop {
        if start == 0 {
            break;
        }
        let prev = tokens[start - 1].text;
        if matches!(prev, ")" | "]") {
            let open = if prev == ")" { "(" } else { "[" };
            let Some(matching) = find_matching_delimiter_backward(tokens, start - 1, open, prev)
            else {
                break;
            };
            start = matching;
            if start > 0 && is_receiver_ident(tokens[start - 1].text) {
                start -= 1;
                if start > 0 && tokens[start - 1].text == "." {
                    start -= 1;
                    continue;
                }
            }
            if start > 0 && matches!(tokens[start - 1].text, ")" | "]") {
                continue;
            }
            break;
        } else if is_receiver_ident(prev) {
            start -= 1;
            if start > 0 && tokens[start - 1].text == "." {
                start -= 1;
                continue;
            }
            break;
        } else {
            break;
        }
    }
    &tokens[start..dot_idx]
}

pub(super) fn collect_function_callees<'a>(body_tokens: &[ShaderToken<'a>]) -> BTreeSet<&'a str> {
    let mut callees = BTreeSet::new();
    for (index, token) in body_tokens.iter().enumerate() {
        let prev = index.checked_sub(1).map(|i| body_tokens[i].text);
        let next = body_tokens.get(index + 1).map(|t| t.text);
        if next == Some("(")
            && token.text.starts_with(shader_identifier_start)
            && !matches!(
                token.text,
                "if" | "else" | "while" | "for" | "switch" | "return"
            )
            && !matches!(prev, Some("@" | "fn"))
        {
            callees.insert(token.text);
        }
    }
    callees
}

pub(super) fn reaches_clip_coverage<'a>(
    fragment_callees: &BTreeSet<&'a str>,
    fn_callees: &BTreeMap<&'a str, BTreeSet<&'a str>>,
) -> bool {
    if fragment_callees.contains("fret_clip_coverage") {
        return true;
    }
    let mut visited = BTreeSet::new();
    let mut stack: Vec<&'a str> = fragment_callees.iter().copied().collect();
    while let Some(callee) = stack.pop() {
        if !visited.insert(callee) {
            continue;
        }
        if let Some(nested) = fn_callees.get(callee) {
            if nested.contains("fret_clip_coverage") {
                return true;
            }
            for &next in nested {
                if fn_callees.contains_key(next) && !visited.contains(next) {
                    stack.push(next);
                }
            }
        }
    }
    false
}

fn check_bounded_loop(loop_tokens: &[ShaderToken<'_>]) -> Result<(), MaterialAdmissionError> {
    let Some(open) = loop_tokens.iter().position(|token| token.text == "{") else {
        return Ok(());
    };
    let Some(close) = find_matching_delimiter(loop_tokens, open, "{", "}") else {
        return Ok(());
    };
    let mut block_stack: Vec<bool> = Vec::new();
    let mut pending_break_target = false;
    for token in &loop_tokens[open + 1..close] {
        match token.text {
            "for" | "while" | "loop" | "switch" => pending_break_target = true,
            "{" => {
                block_stack.push(pending_break_target);
                pending_break_target = false;
            }
            "}" => {
                block_stack.pop();
                pending_break_target = false;
            }
            "return" | "discard" => return Ok(()),
            "break" if !block_stack.iter().any(|&captures| captures) => return Ok(()),
            _ => {}
        }
    }
    Err(MaterialAdmissionError::UnboundedLoop)
}

#[derive(Default)]
pub(super) struct MaterialShaderUsage {
    pub(super) complexity: usize,
    pub(super) payload_words: u16,
}

struct ShaderDelimiter {
    start: usize,
    last_comma: Option<usize>,
}

impl MaterialShaderUsage {
    pub(super) fn scan<'a>(
        &mut self,
        tokens: &[ShaderToken<'a>],
        env: &MaterialTypeEnv<'a, '_>,
        policy: &MaterialAdmissionPolicy,
        glyph: bool,
    ) -> Result<(), MaterialAdmissionError> {
        let mut scopes = vec![env.module_bindings.clone()];
        let body_start = if tokens.first().is_some_and(|t| t.text == "fn")
            && tokens.get(2).is_some_and(|t| t.text == "(")
        {
            let body = tokens.iter().position(|t| t.text == "{");
            let mut param_scope = BTreeMap::new();
            if let Some(param_end) = find_matching_delimiter(tokens, 2, "(", ")")
                && body.is_none_or(|b| param_end < b)
            {
                for param in split_top_level_commas(&tokens[3..param_end]) {
                    let param = strip_leading_attributes(param);
                    if let Some(colon) = param.iter().position(|t| t.text == ":")
                        && colon == 1
                    {
                        let kind = env.classify_type(&param[colon + 1..]);
                        param_scope.insert(param[0].text, kind);
                    }
                }
            }
            scopes.push(param_scope);
            body
        } else {
            None
        };
        let min_scopes = scopes.len();
        let mut pending_binding: Option<(usize, &'a str, BindingKind<'a>)> = None;
        let mut delimiters: Vec<ShaderDelimiter> = Vec::new();
        for (index, token) in tokens.iter().enumerate() {
            if let Some((commit_at, var_name, binding)) = pending_binding
                && index >= commit_at
            {
                if let Some(scope) = scopes.last_mut() {
                    scope.insert(var_name, binding);
                }
                pending_binding = None;
            }
            let prev = index.checked_sub(1).map(|i| tokens[i].text);
            let next = tokens.get(index + 1).map(|token| token.text);
            let in_body = body_start.is_some_and(|start| index > start);
            if in_body && token.text == "loop" {
                check_bounded_loop(&tokens[index..])?;
            }
            let is_call = in_body
                && token.text.starts_with(shader_identifier_start)
                && next == Some("(")
                && !matches!(
                    token.text,
                    "if" | "else" | "while" | "for" | "switch" | "return"
                )
                && !matches!(prev, Some("fn" | "@"));
            let is_expr_op = in_body
                && match token.text {
                    "+" => prev != Some("+"),
                    "-" => prev != Some("-") && next != Some(">"),
                    "*" | "/" | "%" | "^" | "!" | "~" => true,
                    "&" => prev != Some("&"),
                    "|" => prev != Some("|"),
                    "=" => prev == Some("="),
                    _ => false,
                };
            let delta = match token.text {
                "for" | "while" => 32,
                "loop" => 64,
                "if" | "else" | "switch" | "case" | "default" | "continuing" => 4,
                ";" => 1,
                _ if is_call || is_expr_op => 1,
                _ => 0,
            };
            self.complexity = self.complexity.saturating_add(delta);
            if self.complexity > policy.max_statement_complexity {
                return Err(MaterialAdmissionError::ComplexityBudgetExceeded {
                    score: self.complexity,
                    limit: policy.max_statement_complexity,
                });
            }
            if !policy.allow_atomics && is_shader_atomic(token.text) {
                return Err(MaterialAdmissionError::AtomicsDisallowed);
            }
            if in_body {
                match token.text {
                    "{" => scopes.push(BTreeMap::new()),
                    "}" if scopes.len() > min_scopes => {
                        scopes.pop();
                    }
                    "let" | "var" | "const" => {
                        let mut cur = index + 1;
                        if token.text == "var"
                            && tokens.get(cur).is_some_and(|t| t.text == "<")
                            && let Some(close) = find_matching_delimiter(tokens, cur, "<", ">")
                        {
                            cur = close + 1;
                        }
                        if let Some(name_tok) = tokens.get(cur)
                            && name_tok.text.starts_with(shader_identifier_start)
                        {
                            let var_name = name_tok.text;
                            cur += 1;
                            let mut binding = BindingKind::Other;
                            let mut commit_at = cur;
                            if tokens.get(cur).is_some_and(|t| t.text == ":") {
                                let type_end = find_type_end(tokens, cur + 1);
                                binding = env.classify_type(&tokens[cur + 1..type_end]);
                                cur = type_end;
                                commit_at = type_end;
                            }
                            if tokens.get(cur).is_some_and(|t| t.text == "=") {
                                let expr_end = find_expr_end(tokens, cur + 1);
                                let init_kind =
                                    classify_expr(&tokens[cur + 1..expr_end], &scopes, env);
                                if binding == BindingKind::Other {
                                    binding = init_kind;
                                }
                                commit_at = expr_end;
                            }
                            pending_binding = Some((commit_at, var_name, binding));
                        }
                    }
                    _ => {}
                }
            }
            match token.text {
                "(" | "[" => delimiters.push(ShaderDelimiter {
                    start: index,
                    last_comma: None,
                }),
                "," if next != Some(")") => {
                    if let Some(delimiter) = delimiters.last_mut() {
                        delimiter.last_comma = Some(index);
                    }
                }
                ")" | "]" => {
                    let Some(delimiter) = delimiters.pop() else {
                        continue;
                    };
                    let Some(ident_idx) = delimiter.start.checked_sub(1) else {
                        continue;
                    };
                    let preceding = tokens[ident_idx].text;
                    let slot = match (token.text, preceding, delimiter.last_comma) {
                        ("]", "payload", _)
                            if ident_idx >= 2 && tokens[ident_idx - 1].text == "." =>
                        {
                            let receiver = receiver_before_dot(tokens, ident_idx - 1);
                            if classify_expr(receiver, &scopes, env) != BindingKind::Instance {
                                continue;
                            }
                            &tokens[delimiter.start + 1..index]
                        }
                        ("]", ident, _)
                            if (ident_idx == 0 || tokens[ident_idx - 1].text != ".")
                                && lookup_binding(&scopes, ident) == BindingKind::PayloadArray =>
                        {
                            &tokens[delimiter.start + 1..index]
                        }
                        (")", "fret_glyph_payload_vec4", None) if glyph && in_body => {
                            trim_token_comma(&tokens[delimiter.start + 1..index])
                        }
                        (")", "fret_material_payload_vec4", Some(comma)) => {
                            trim_token_comma(&tokens[comma + 1..index])
                        }
                        _ => continue,
                    };
                    self.record_payload_access(slot, &tokens[index + 1..], policy)?;
                }
                "payload" if next != Some("[") && index >= 2 && tokens[index - 1].text == "." => {
                    let receiver = receiver_before_dot(tokens, index - 1);
                    if classify_expr(receiver, &scopes, env) == BindingKind::Instance {
                        // Taking the entire array can make every word available through an alias.
                        check_payload_extent(MAX_PAYLOAD_BYTES, policy)?;
                        self.payload_words = u16::MAX;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn record_payload_access(
        &mut self,
        slot: &[ShaderToken<'_>],
        suffix: &[ShaderToken<'_>],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(), MaterialAdmissionError> {
        let slot = payload_literal_index(slot);
        if let Some(slot) = slot
            && slot >= MAX_PAYLOAD_BYTES / PAYLOAD_SLOT_BYTES
        {
            let accessed_bytes = slot.saturating_add(1).saturating_mul(PAYLOAD_SLOT_BYTES);
            return Err(MaterialAdmissionError::PayloadOutOfRange {
                accessed_bytes,
                limit: policy.max_payload_bytes,
            });
        }
        let components = match suffix {
            [dot, swizzle, ..] if dot.text == "." => payload_swizzle(swizzle.text),
            [open, index, close, ..] if open.text == "[" && close.text == "]" => {
                shader_u32(index.text)
                    .filter(|&index| index < 4)
                    .map_or(0b1111, |index| 1 << index)
            }
            _ => 0b1111,
        };
        let words = slot.map_or(components * 0x1111, |slot| components << (slot * 4));
        let end_word = (u16::BITS - words.leading_zeros()) as usize;
        check_payload_extent(end_word * PAYLOAD_WORD_BYTES, policy)?;
        self.payload_words |= words;
        Ok(())
    }
}

fn payload_literal_index(mut tokens: &[ShaderToken<'_>]) -> Option<usize> {
    while let [open, inside @ .., close] = tokens {
        if open.text != "(" || close.text != ")" {
            break;
        }
        tokens = inside;
    }
    match tokens {
        [value] => shader_u32(value.text).map(|value| value as usize),
        [minus, value] if minus.text == "-" => {
            shader_u32(value.text).map(|value| if value == 0 { 0 } else { usize::MAX })
        }
        _ => None,
    }
}

fn payload_swizzle(text: &str) -> u16 {
    let mut components = 0;
    for component in text.bytes() {
        components |= match component {
            b'x' | b'r' => 1,
            b'y' | b'g' => 2,
            b'z' | b'b' => 4,
            b'w' | b'a' => 8,
            _ => return 0b1111,
        };
    }
    components
}

fn is_shader_atomic(token: &str) -> bool {
    matches!(
        token,
        "atomic"
            | "atomicLoad"
            | "atomicStore"
            | "atomicAdd"
            | "atomicSub"
            | "atomicMax"
            | "atomicMin"
            | "atomicAnd"
            | "atomicOr"
            | "atomicXor"
            | "atomicExchange"
            | "atomicCompareExchangeWeak"
            | "textureAtomicAdd"
            | "textureAtomicMin"
            | "textureAtomicMax"
            | "textureAtomicAnd"
            | "textureAtomicOr"
            | "textureAtomicXor"
    )
}
