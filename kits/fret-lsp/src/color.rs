//! Static source colors. Never evaluate user code or request a package build.
use crate::{
    index::Index,
    positions::range,
    syntax::{ancestors, context, spelling},
};
use fret_syntax::{
    SyntaxKind as K, SyntaxNode,
    ast::{self, AstNode, Expr},
};
use fret_tooling::{
    ByteSpan, Source,
    semantic::{DocumentIndex, ReferenceKind, SymbolKind},
};
use tower_lsp_server::ls_types::{Color, ColorInformation, ColorPresentation, Range, TextEdit};

fn hex(raw: &str) -> Option<Color> {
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
    let [red, green, blue, alpha] = lanes.map(|v| f32::from(v) / 255.);
    Some(Color {
        red,
        green,
        blue,
        alpha,
    })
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

fn mix(a: Color, b: Color, t: f64) -> Color {
    let linear = |v: f32| {
        let v = f64::from(v);
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    let t = t.clamp(0., 1.);
    let left = f64::from(a.alpha) * (1. - t);
    let right = f64::from(b.alpha) * t;
    let alpha = left + right;
    let channel = |a, b| {
        if alpha == 0. {
            0.
        } else {
            encode((left * linear(a) + right * linear(b)) / alpha)
        }
    };
    Color {
        red: channel(a.red, b.red),
        green: channel(a.green, b.green),
        blue: channel(a.blue, b.blue),
        alpha: alpha as f32,
    }
}

fn number(arg: ast::Arg) -> Option<f64> {
    let value = arg.value()?;
    let text = value.syntax().text().trim();
    let number: f64 = text.parse().ok()?;
    number.is_finite().then_some(number)
}

fn hue(arg: ast::Arg) -> Option<f64> {
    let value = arg.value()?;
    let text = value.syntax().text().trim();
    let h = if let Some(n) = text.strip_suffix("deg") {
        n.parse::<f64>().ok()?.to_radians()
    } else if let Some(n) = text.strip_suffix("turn") {
        n.parse::<f64>().ok()? * std::f64::consts::TAU
    } else {
        text.strip_suffix("rad").unwrap_or(text).parse().ok()?
    };
    h.is_finite().then_some(h)
}

fn evaluate(
    index: &Index,
    doc: &DocumentIndex,
    node: &SyntaxNode,
    remaining: &mut u8,
) -> Option<Color> {
    // Share the work limit across branches as well as token alias chains.
    *remaining = remaining.checked_sub(1)?;
    match Expr::cast(node.clone())? {
        Expr::Literal(literal) => hex(literal.value()?.text()),
        Expr::Token(query) => {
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
                "srgba" | "linear_rgba" => {
                    let rgb = [
                        number(args.next()?)?,
                        number(args.next()?)?,
                        number(args.next()?)?,
                    ];
                    let [red, green, blue] = if name.syntax().text().trim() == "srgba" {
                        rgb.map(unit)
                    } else {
                        rgb.map(encode)
                    };
                    Color {
                        red,
                        green,
                        blue,
                        alpha: unit(number(args.next()?)?),
                    }
                }
                "mix_color" => {
                    let left = evaluate(index, doc, args.next()?.value()?.syntax(), remaining)?;
                    let right = evaluate(index, doc, args.next()?.value()?.syntax(), remaining)?;
                    mix(left, right, number(args.next()?)?)
                }
                "with_alpha" => {
                    let base = evaluate(index, doc, args.next()?.value()?.syntax(), remaining)?;
                    Color {
                        alpha: unit(number(args.next()?)?),
                        ..base
                    }
                }
                "oklch" => {
                    let (l, c, h) = (
                        number(args.next()?)?,
                        number(args.next()?)?,
                        hue(args.next()?)?,
                    );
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
                    let [red, green, blue] = rgb.map(encode);
                    Color {
                        red,
                        green,
                        blue,
                        alpha: 1.,
                    }
                }
                _ => return None,
            };
            args.next().is_none().then_some(color)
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
                colors.push(ColorInformation { range, color });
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
            Some((span, format!("{} → {}", text, label(color))))
        })
        .last()
}
