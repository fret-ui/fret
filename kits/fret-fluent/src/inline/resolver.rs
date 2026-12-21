use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    fmt, ptr,
    rc::Rc,
};

use fluent_bundle::FluentValue;
use fluent_syntax::{
    ast::{Entry, Expression, InlineExpression, Pattern, PatternElement},
    parser, serializer,
};
use intl_memoizer::concurrent::IntlLangMemoizer;

use super::{Chunk, Markup, Parts};

pub(crate) type SlotValues = Rc<[Box<str>]>;

thread_local! {
    static LITERAL: Cell<Option<(*const u8, usize)>> = const { Cell::new(None) };
    static SLOT_VALUES: RefCell<Option<SlotValues>> = const { RefCell::new(None) };
}

// Fluent only calls this transform for catalog TextElements, then writes the
// returned slice. References preserve that path, while strings resolved as
// arguments, string literals or function results take the ordinary text path.
pub(crate) fn track_literal(text: &str) -> Cow<'_, str> {
    LITERAL.set(Some((text.as_ptr(), text.len())));
    Cow::Borrowed(text)
}

pub(crate) fn format_placeable(
    value: &FluentValue<'_>,
    memoizer: &IntlLangMemoizer,
) -> Option<String> {
    if matches!(value, FluentValue::String(Cow::Borrowed(text)) if is_slot(text)) {
        // Preserve the borrowed slice for the writer, like the compiled slot path.
        return None;
    }
    crate::format_placeable(value, memoizer)
}

fn is_slot(text: &str) -> bool {
    SLOT_VALUES.with_borrow(|values| {
        values.as_deref().is_some_and(|values| {
            // Direct Fluent variable writes borrow the argument. Resolving a
            // function argument copies it, so equal output stays ordinary text.
            values.iter().any(|value| ptr::eq(value.as_ref(), text))
        })
    })
}

pub(crate) struct Writer<'parts, 'output> {
    parts: &'parts mut Parts<'output>,
    previous_literal: Option<(*const u8, usize)>,
    previous_slots: Option<SlotValues>,
}

impl<'parts, 'output> Writer<'parts, 'output> {
    pub(crate) fn new(parts: &'parts mut Parts<'output>, slots: &SlotValues) -> Self {
        Self {
            parts,
            previous_literal: LITERAL.take(),
            previous_slots: SLOT_VALUES.replace(Some(Rc::clone(slots))),
        }
    }
}

impl Drop for Writer<'_, '_> {
    fn drop(&mut self) {
        LITERAL.set(self.previous_literal);
        SLOT_VALUES.set(self.previous_slots.take());
    }
}

impl fmt::Write for Writer<'_, '_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if LITERAL.take() == Some((text.as_ptr(), text.len())) {
            let mut markup = Markup::default();
            markup.write(text, |part| self.parts.chunk(part))?;
            markup.finish()?;
        } else if !is_slot(text) {
            self.parts.text.push_str(text);
        } else if !self.parts.slot(text) {
            return Err(fmt::Error);
        }
        Ok(())
    }
}

pub(crate) fn source_for_inline(source: &str) -> String {
    if !source.contains("</") {
        return source.to_owned();
    }
    let mut resource = parser::parse_runtime(source.to_owned()).expect("validated Fluent resource");
    for entry in &mut resource.body {
        let (value, attributes) = match entry {
            Entry::Message(message) => (message.value.as_mut(), &mut message.attributes),
            Entry::Term(term) => (Some(&mut term.value), &mut term.attributes),
            _ => continue,
        };
        for pattern in value
            .into_iter()
            .chain(attributes.iter_mut().map(|attr| &mut attr.value))
        {
            rewrite_pattern(pattern);
        }
    }
    serializer::serialize(&resource)
}

fn rewrite_pattern(pattern: &mut Pattern<String>) {
    if pattern.elements.iter().any(
        |element| matches!(element, PatternElement::TextElement { value } if value.contains("</")),
    ) {
        pattern.elements = inline_elements(pattern).unwrap_or_else(|_| {
            // A bad tag invalidates this pattern only if Fluent selects it.
            vec![PatternElement::TextElement {
                value: "<invalid-inline-slot/>".to_owned(),
            }]
        });
    }
    for element in &mut pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            rewrite_expression(expression);
        }
    }
}

fn inline_elements(pattern: &Pattern<String>) -> Result<Vec<PatternElement<String>>, fmt::Error> {
    let mut markup = Markup::default();
    let mut elements = Vec::with_capacity(pattern.elements.len());
    for element in &pattern.elements {
        match element {
            PatternElement::TextElement { value } => {
                let mut text = String::new();
                markup.write(value, |part| {
                    match part {
                        Chunk::Text(value) => text.push_str(value),
                        Chunk::Slot {
                            opening,
                            self_closing,
                            ..
                        } => {
                            text.push('<');
                            text.push_str(opening);
                            if !self_closing {
                                text.push('/');
                            }
                            text.push('>');
                        }
                    }
                    Ok(())
                })?;
                if !text.is_empty() {
                    elements.push(PatternElement::TextElement { value: text });
                }
            }
            PatternElement::Placeable { .. } if markup.visible() => elements.push(element.clone()),
            PatternElement::Placeable { .. } => {}
        }
    }
    markup.finish()?;
    Ok(elements)
}

fn rewrite_expression(expression: &mut Expression<String>) {
    match expression {
        Expression::Select { variants, .. } => {
            for variant in variants {
                rewrite_pattern(&mut variant.value);
            }
        }
        Expression::Inline(InlineExpression::Placeable { expression }) => {
            rewrite_expression(expression);
        }
        Expression::Inline(_) => {}
    }
}
