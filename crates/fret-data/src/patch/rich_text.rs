use crate::UiValue;
use fret_core::layout::Length;
use fret_core::text::{FontWeight, InlineBox, RichText, RichToken, TextSpan};

const PLACEHOLDER: char = RichToken::PLACEHOLDER;

#[derive(Clone, Copy, Debug)]
pub(crate) enum SpanStyle {
    Color,
    Weight,
    Size,
    Underline,
    Strikethrough,
    Overline,
    Link,
}

impl SpanStyle {
    pub(crate) fn named(name: &str) -> Option<Self> {
        Some(match name {
            "color" => Self::Color,
            "weight" => Self::Weight,
            "size" => Self::Size,
            "underline" => Self::Underline,
            "strikethrough" => Self::Strikethrough,
            "overline" => Self::Overline,
            "link" => Self::Link,
            _ => return None,
        })
    }

    pub(crate) fn apply(self, span: &mut TextSpan, value: &UiValue) -> Option<()> {
        match self {
            Self::Color => {
                let color = value.as_color()?;
                if !color.to_array().into_iter().all(f32::is_finite) {
                    return None;
                }
                span.color = Some(color);
            }
            Self::Weight => span.weight = Some(FontWeight::new(number(value)?)),
            Self::Size => {
                let size = match value {
                    UiValue::Length(Length::Px(size)) => *size,
                    _ => number(value)?,
                };
                if !size.is_finite() || size <= 0.0 {
                    return None;
                }
                span.size = Some(size);
            }
            Self::Underline => span.underline = value.as_bool()?,
            Self::Strikethrough => span.strikethrough = value.as_bool()?,
            Self::Overline => span.overline = value.as_bool()?,
            Self::Link => {
                let link = value.as_str()?;
                if link.trim().is_empty()
                    || link.contains([RichToken::PLACEHOLDER, RichToken::JOINER])
                {
                    return None;
                }
                span.link_id = Some(link.into());
            }
        }
        Some(())
    }
}

fn number(value: &UiValue) -> Option<f32> {
    let value = match value {
        UiValue::I64(value) => *value as f32,
        UiValue::F64(value) => *value as f32,
        _ => return None,
    };
    value.is_finite().then_some(value)
}

fn read_style(value: &UiValue) -> Option<TextSpan> {
    let mut span = TextSpan::default();
    for (name, value) in value.as_object()? {
        SpanStyle::named(name)?.apply(&mut span, value)?;
    }
    Some(span)
}

fn read(value: &UiValue) -> Option<(RichText, &str)> {
    let fields = value.as_object()?;
    let text = fields.get("@rich-text")?.as_str()?;
    let alt = fields.get("alt")?.as_str()?.trim_matches(PLACEHOLDER);
    if alt.contains(PLACEHOLDER) {
        return None;
    }
    let boxes = fields.get("boxes")?.as_list()?;
    let mut inline_boxes = Vec::with_capacity(boxes.len());
    for (id, item) in boxes.iter().enumerate() {
        let [index, width, height] = item.as_list()? else {
            return None;
        };
        let index = usize::try_from(index.as_u64()?).ok()?;
        let width = width.as_f64()? as f32;
        let height = height.as_f64()? as f32;
        if !text.get(index..)?.starts_with(PLACEHOLDER)
            || ![width, height]
                .into_iter()
                .all(|value| value.is_finite() && value > 0.0)
        {
            return None;
        }
        if inline_boxes
            .last()
            .is_some_and(|item: &InlineBox| item.index >= index)
        {
            return None;
        }
        inline_boxes.push(InlineBox {
            id: id as u64,
            index,
            width,
            height,
            baseline: None,
            vertical_align: Default::default(),
        });
    }
    if text.matches(PLACEHOLDER).count() != boxes.len() {
        return None;
    }
    let mut spans = Vec::<TextSpan>::new();
    if let Some(items) = fields.get("spans") {
        for item in items.as_list()? {
            let [start, end, style] = item.as_list()? else {
                return None;
            };
            let start = usize::try_from(start.as_u64()?).ok()?;
            let end = usize::try_from(end.as_u64()?).ok()?;
            if start >= end
                || spans.last().is_some_and(|span| span.range.end > start)
                || text.get(start..end)?.contains(PLACEHOLDER)
            {
                return None;
            }
            let mut span = read_style(style)?;
            span.range = start..end;
            spans.push(span);
        }
    }
    Some((
        RichText {
            text: text.into(),
            spans,
            inline_boxes,
        },
        alt,
    ))
}

pub(crate) fn valid_structured(value: &UiValue) -> bool {
    read(value).is_some()
}
