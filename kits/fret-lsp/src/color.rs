//! Static source colors. Never evaluate user code or request a package build.
use crate::{
    index::Index,
    positions::range,
    syntax::{ancestors, context, spelling},
};
use fret_syntax::{
    BuiltinDirective, SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode, Expr},
};
use fret_tooling::{
    ByteSpan, Source,
    semantic::{DocumentIndex, ReferenceKind, SymbolKind},
};
use tower_lsp_server::ls_types::{Color, ColorInformation, ColorPresentation, Range, TextEdit};

fn hex(raw: &str) -> Option<Linear> {
    let digits = raw.strip_prefix('#')?;
    let mut lanes = [255; 4];
    match digits.len() {
        3 | 4 => {
            for (lane, c) in lanes.iter_mut().zip(digits.chars()) {
                *lane = c.to_digit(16)? as u8 * 17;
            }
        }
        6 | 8 => {
            for (lane, pair) in lanes.iter_mut().zip(digits.as_bytes().as_chunks::<2>().0) {
                *lane = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
            }
        }
        _ => return None,
    }
    let [r, g, b, a] = lanes.map(|v| f32::from(v) / 255.);
    Some(Linear::new([r, g, b].map(decode), a))
}

fn label(color: Color) -> String {
    let [r, g, b, a] = [color.red, color.green, color.blue, color.alpha]
        .map(|v| (v.clamp(0., 1.) * 255.).round() as u8);
    let mut text = format!("#{r:02x}{g:02x}{b:02x}");
    if a != 255 {
        text.push_str(&format!("{a:02x}"));
    }
    text
}

pub(crate) fn presentation(color: Color, range: Range) -> ColorPresentation {
    let label = label(color);
    ColorPresentation {
        text_edit: Some(TextEdit {
            range,
            new_text: label.clone(),
        }),
        label,
        additional_text_edits: None,
    }
}

fn encode(linear: f64) -> f32 {
    let c = linear.clamp(0., 1.);
    if c <= 0.0031308 {
        (12.92 * c) as f32
    } else {
        (1.055 * c.powf(1. / 2.4) - 0.055) as f32
    }
}

fn decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

// Keep compiler-style premultiplied HDR lanes until the protocol boundary.
struct Linear([f32; 4]);
impl Linear {
    fn new([r, g, b]: [f32; 3], a: f32) -> Self {
        Self([r * a, g * a, b * a, a])
    }
    fn rgb(&self) -> [f32; 3] {
        let [r, g, b, a] = self.0;
        if a > 0. {
            [r / a, g / a, b / a]
        } else {
            [0.; 3]
        }
    }
    fn display(&self) -> Color {
        let [red, green, blue] = self.rgb().map(|v| encode(v.into()));
        Color {
            red,
            green,
            blue,
            alpha: self.0[3],
        }
    }
}
fn mix(a: Linear, b: Linear, t: f64) -> Linear {
    let t = t.clamp(0., 1.);
    Linear(std::array::from_fn(|i| {
        let (x, y) = (f64::from(a.0[i]), f64::from(b.0[i]));
        (x + (y - x) * t) as f32
    }))
}

fn number(arg: ast::Arg) -> Option<f64> {
    let value = arg.value()?;
    let digits = value.syntax().text().trim().replace('_', "");
    let text = digits.as_str();
    let number: f64 = text.parse().ok()?;
    number.is_finite().then_some(number)
}

fn hue(arg: ast::Arg) -> Option<f64> {
    let value = arg.value()?;
    let digits = value.syntax().text().trim().replace('_', "");
    let text = digits.as_str();
    let h = if let Some(n) = text.strip_suffix("deg") {
        n.parse::<f64>().ok()?.to_radians()
    } else if let Some(n) = text.strip_suffix("turn") {
        n.parse::<f64>().ok()? * std::f64::consts::TAU
    } else {
        text.strip_suffix("rad").unwrap_or(text).parse().ok()?
    };
    h.is_finite().then_some(h)
}

fn token_segment_name(segment: &ast::TokenSegment) -> Option<String> {
    match segment {
        ast::TokenSegment::Field(field) => Some(field.identifier()?.text().to_owned()),
        ast::TokenSegment::StringIndex(token) => fret_syntax::decode_string_literal(token.text()),
    }
}

fn token_path_parts(path: &ast::TokenPath) -> Option<(Vec<String>, Vec<String>)> {
    let head = path
        .head()
        .map(|tok| {
            if tok.kind() == K::Ident {
                Some(tok.text().to_owned())
            } else {
                fret_syntax::decode_string_literal(tok.text())
            }
        })
        .collect::<Option<Vec<_>>>()?;
    let segments = path
        .segments()
        .map(|seg| token_segment_name(&seg))
        .collect::<Option<Vec<_>>>()?;
    Some((head, segments))
}

fn find_patch_override(
    patch: &ast::ThemePatch,
    schema_head: &[String],
    segments: &[String],
    prefix: &[String],
) -> Option<Expr> {
    for entry in patch.entries() {
        let Some(entry_path) = entry.path() else {
            continue;
        };
        let Some((head, tail)) = token_path_parts(&entry_path) else {
            continue;
        };
        if entry.has_dollar() || head.len() > 1 {
            if !prefix.is_empty() {
                continue;
            }
            if head == schema_head && tail == segments {
                return entry.value();
            }
            if head == schema_head
                && segments.starts_with(&tail)
                && let Some(group) = entry.group()
                && let Some(found) =
                    find_patch_override(&group, schema_head, &segments[tail.len()..], &[])
            {
                return Some(found);
            }
        } else {
            let mut full = prefix.to_vec();
            full.extend(head);
            full.extend(tail);
            if full == segments
                && let Some(val) = entry.value()
            {
                return Some(val);
            }
            if segments.starts_with(&full)
                && let Some(group) = entry.group()
                && let Some(found) = find_patch_override(&group, schema_head, segments, &full)
            {
                return Some(found);
            }
        }
    }
    None
}

fn enclosing_patch_override(query_node: &SyntaxNode, query: &ast::Query) -> Option<Expr> {
    let query_path = query.path()?;
    let (head, segments) = token_path_parts(&query_path)?;
    if head.is_empty() || segments.is_empty() {
        return None;
    }
    let query_range = query_node.range();
    for ancestor in ancestors(query_node) {
        let Some(node) = ast::Node::cast(ancestor.clone()) else {
            continue;
        };
        let patches: Vec<_> = node
            .directives()
            .chain(
                node.items()
                    .filter_map(|item| ast::Directive::cast(item.syntax().clone())?.attachment()),
            )
            .filter(|directive| directive.builtin() == Some(BuiltinDirective::Theme))
            .filter_map(|directive| directive.theme_patch())
            .collect();
        for patch in patches.into_iter().rev() {
            let patch_range = patch.syntax().range();
            // Do not let a patch entry recursively override queries inside its own RHS.
            if patch_range.start <= query_range.start && query_range.end <= patch_range.end {
                continue;
            }
            if let Some(expr) = find_patch_override(&patch, &head, &segments, &[]) {
                return Some(expr);
            }
        }
    }
    None
}

fn evaluate(
    index: &Index,
    doc: &DocumentIndex,
    node: &SyntaxNode,
    remaining: &mut u8,
) -> Option<Linear> {
    // Share the work limit across branches as well as token alias chains.
    *remaining = remaining.checked_sub(1)?;
    match Expr::cast(node.clone())? {
        Expr::Literal(literal) => hex(literal.value()?.text()),
        Expr::Token(query) => {
            if let Some(patched) = enclosing_patch_override(node, &query)
                && let Some(color) = evaluate(index, doc, patched.syntax(), remaining)
            {
                return Some(color);
            }
            let path = query.path()?.syntax().range();
            let refs = doc.references();
            let end = refs.partition_point(|r| r.span.bytes.end <= path.end as usize);
            let reference = refs.get(end.checked_sub(1)?)?;
            if reference.kind != ReferenceKind::Token
                || reference.span.bytes.start < path.start as usize
            {
                return None;
            }
            let (target, _) = index.resolve_reference(doc, reference)?;
            if target.symbol().kind != SymbolKind::Token {
                return None;
            }
            let field = ast::TokenField::cast(target.syntax()?)?;
            evaluate(index, target.index, field.value()?.syntax(), remaining)
        }
        Expr::Call(call) => {
            let name = call.name()?;
            let mut args = call.arguments();
            let unit = |n: f64| n.clamp(0., 1.) as f32;
            let color = match name.syntax().text().trim() {
                "rgba" | "srgba" | "linear_rgba" => {
                    let rgb = [
                        number(args.next()?)?,
                        number(args.next()?)?,
                        number(args.next()?)?,
                    ];
                    let rgb = if name.syntax().text().trim() != "linear_rgba" {
                        rgb.map(unit).map(decode)
                    } else {
                        rgb.map(|v| v.max(0.) as f32)
                    };
                    Linear::new(rgb, unit(number(args.next()?)?))
                }
                "mix_color" => {
                    let left = evaluate(index, doc, args.next()?.value()?.syntax(), remaining)?;
                    let right = evaluate(index, doc, args.next()?.value()?.syntax(), remaining)?;
                    mix(left, right, number(args.next()?)?)
                }
                "with_alpha" => {
                    let base = evaluate(index, doc, args.next()?.value()?.syntax(), remaining)?;
                    Linear::new(base.rgb(), unit(number(args.next()?)?))
                }
                "oklch" => {
                    let (l, c, h) = (
                        number(args.next()?)?,
                        number(args.next()?)?,
                        hue(args.next()?)?,
                    );
                    let alpha = match args.next() {
                        Some(a) => unit(number(a)?),
                        None => 1.,
                    };
                    let (a, b) = (c * h.cos(), c * h.sin());
                    let x = (l + 0.3963377774 * a + 0.2158037573 * b).powi(3);
                    let y = (l - 0.1055613458 * a - 0.0638541728 * b).powi(3);
                    let z = (l - 0.0894841775 * a - 1.291485548 * b).powi(3);
                    let rgb = [
                        4.0767416621 * x - 3.3077115913 * y + 0.2309699292 * z,
                        -1.2684380046 * x + 2.6097574011 * y - 0.3413193965 * z,
                        -0.0041960863 * x - 0.7034186147 * y + 1.707614701 * z,
                    ];
                    if !rgb.into_iter().all(f64::is_finite) {
                        return None;
                    }
                    Linear::new(rgb.map(|v| v.max(0.) as f32), alpha)
                }
                _ => return None,
            };
            (args.next().is_none() && color.0.iter().all(|v| v.is_finite())).then_some(color)
        }
        _ => None,
    }
}

pub(crate) fn colors(index: &Index, doc: &DocumentIndex, source: &Source) -> Vec<ColorInformation> {
    let mut colors = Vec::new();
    let mut until = 0;
    for node in doc.parse().root().descendants() {
        if node.range().start as usize >= until
            && matches!(node.kind(), K::LiteralExpr | K::CallExpr | K::Query)
            && let Some(color) = evaluate(index, doc, &node, &mut 32)
        {
            let (_, span) = spelling(&node);
            if let Some(range) = range(source, span) {
                colors.push(ColorInformation {
                    range,
                    color: color.display(),
                });
                until = span.end;
            }
        }
    }
    colors
}

pub(crate) fn hover(index: &Index, doc: &DocumentIndex, byte: usize) -> Option<(ByteSpan, String)> {
    let context = context(doc, byte);
    ancestors(&context)
        .filter_map(|node| {
            let color = evaluate(index, doc, node, &mut 32)?;
            let (text, span) = spelling(node);
            Some((span, format!("{} → {}", text, label(color.display()))))
        })
        .last()
}
