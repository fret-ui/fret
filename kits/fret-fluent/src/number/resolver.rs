use fluent_bundle::{FluentError, FluentResource, FluentValue, concurrent::FluentBundle};
use fluent_syntax::{ast, parser, serializer};

use super::{
    FluentInteger, FluentUnsignedInteger, Number, NumberRules, NumericLiteral, plural_keyword,
};

const SELECTOR: &str = "FRET_INTERNAL_NUMBER_SELECT";
const INTEGER: &str = "FRET_INTERNAL_NUMBER_INTEGER";

pub(crate) fn add_number_helpers(
    bundle: &mut FluentBundle<FluentResource>,
    rules: NumberRules,
) -> Result<(), FluentError> {
    bundle.add_function(INTEGER, |args, _| match args {
        [FluentValue::String(value)] => NumericLiteral::parse(value)
            .filter(|literal| literal.number.is_wide_integer())
            .map_or(FluentValue::None, |literal| {
                literal.number.into_fluent(literal.options)
            }),
        _ => FluentValue::None,
    })?;
    bundle.add_function(SELECTOR, move |args, _| select(args, &rules))
}

fn select<'a>(args: &[FluentValue<'a>], rules: &NumberRules) -> FluentValue<'a> {
    let [value, keys @ ..] = args else {
        return FluentValue::None;
    };
    let (number, options) = match value {
        FluentValue::Number(value) => (Number::Float(value.value), &value.options),
        FluentValue::Custom(value) => {
            let value = value.as_ref().as_any();
            if let Some(value) = value.downcast_ref::<FluentInteger>() {
                (Number::Integer(value.value), &value.options)
            } else if let Some(value) = value.downcast_ref::<FluentUnsignedInteger>() {
                (Number::Unsigned(value.value), &value.options)
            } else {
                return FluentValue::None;
            }
        }
        _ => return FluentValue::None,
    };

    let mut category = None;
    for (index, key) in keys.iter().enumerate() {
        let FluentValue::String(key) = key else {
            continue;
        };
        let matched = if let Some(key) = plural_keyword(key) {
            *category.get_or_insert_with(|| number.select(rules.for_type(options.r#type), options))
                == Some(key)
        } else {
            NumericLiteral::parse(key).is_some_and(|key| key.matches(number, options))
        };
        if matched {
            return FluentValue::from(variant_name(index));
        }
    }
    FluentValue::None
}

/// Preserves wide NUMBER literals and routes selectors through the compiled matching rules.
pub(crate) fn rewrite_numbers(resource: &FluentResource) -> Option<String> {
    if !resource.source().contains("NUMBER") {
        return None;
    }
    let mut ast = parser::parse_runtime(resource.source().to_owned())
        .expect("FluentResource already validated the source");
    let mut changed = false;
    for entry in &mut ast.body {
        let (value, attributes) = match entry {
            ast::Entry::Message(message) => (message.value.as_mut(), &mut message.attributes),
            ast::Entry::Term(term) => (Some(&mut term.value), &mut term.attributes),
            _ => continue,
        };
        changed |= value.is_some_and(rewrite_pattern);
        for attribute in attributes {
            changed |= rewrite_pattern(&mut attribute.value);
        }
    }
    changed.then(|| serializer::serialize(&ast))
}

fn rewrite_pattern(pattern: &mut ast::Pattern<String>) -> bool {
    let mut changed = false;
    for element in &mut pattern.elements {
        if let ast::PatternElement::Placeable { expression } = element {
            changed |= rewrite_expression(expression);
        }
    }
    changed
}

fn rewrite_expression(expression: &mut ast::Expression<String>) -> bool {
    let (selector, variants) = match expression {
        ast::Expression::Inline(inline) => return rewrite_inline(inline),
        ast::Expression::Select { selector, variants } => (selector, variants),
    };
    let mut changed = rewrite_inline(selector);
    for variant in variants.iter_mut() {
        changed |= rewrite_pattern(&mut variant.value);
    }
    if let ast::InlineExpression::FunctionReference { id, arguments } = selector
        && id.name == "NUMBER"
    {
        let mut positional = Vec::with_capacity(1 + variants.len());
        positional.push(ast::InlineExpression::FunctionReference {
            id: ast::Identifier {
                name: std::mem::replace(&mut id.name, SELECTOR.into()),
            },
            arguments: std::mem::take(arguments),
        });
        for (index, variant) in variants.iter_mut().enumerate() {
            let name = variant_name(index);
            let key = std::mem::replace(&mut variant.key, ast::VariantKey::Identifier { name });
            let value = match key {
                ast::VariantKey::Identifier { name } => name,
                ast::VariantKey::NumberLiteral { value } => value,
            };
            positional.push(ast::InlineExpression::StringLiteral { value });
        }
        arguments.positional = positional;
        changed = true;
    }
    changed
}

fn rewrite_inline(inline: &mut ast::InlineExpression<String>) -> bool {
    use ast::InlineExpression::*;

    let mut changed = false;
    let arguments = match inline {
        FunctionReference { id, arguments } if id.name == "NUMBER" => {
            if let Some(NumberLiteral { value }) = arguments.positional.first_mut()
                && NumericLiteral::parse(value)
                    .is_some_and(|literal| literal.number.is_wide_integer())
            {
                let value = std::mem::take(value);
                arguments.positional[0] = FunctionReference {
                    id: ast::Identifier {
                        name: INTEGER.into(),
                    },
                    arguments: ast::CallArguments {
                        positional: vec![StringLiteral { value }],
                        named: Vec::new(),
                    },
                };
                changed = true;
            }
            arguments
        }
        FunctionReference { arguments, .. }
        | TermReference {
            arguments: Some(arguments),
            ..
        } => arguments,
        Placeable { expression } => return rewrite_expression(expression),
        _ => return false,
    };
    for argument in &mut arguments.positional {
        changed |= rewrite_inline(argument);
    }
    changed
}

fn variant_name(index: usize) -> String {
    format!("variant-{index}")
}
