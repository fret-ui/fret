use crate::UiValue;
use fret_core::layout::Length;
use fret_core::text::{
    FontWeight, InlineBox, RichInlineCatalog, RichText, RichToken, RichTokenPaint, TextSpan,
    VerticalAlign,
};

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

fn read_box(id: u64, item: &UiValue) -> Option<InlineBox> {
    let [index, width, height, settings @ ..] = item.as_list()? else {
        return None;
    };
    let index = usize::try_from(index.as_u64()?).ok()?;
    let width = width.as_f64()? as f32;
    let height = height.as_f64()? as f32;
    if ![width, height]
        .into_iter()
        .all(|value| value.is_finite() && value > 0.0)
    {
        return None;
    }
    let (baseline, align) = match settings {
        [] => (None, None),
        [baseline] => (Some(baseline), None),
        [baseline, align] => (Some(baseline), Some(align)),
        _ => return None,
    };
    let baseline = match baseline {
        None | Some(UiValue::Null) => None,
        Some(value) => {
            let value = match value {
                UiValue::I64(value) => *value as f32,
                value => value.as_f64()? as f32,
            };
            if !value.is_finite() {
                return None;
            }
            Some(value)
        }
    };
    let vertical_align = match align {
        None | Some(UiValue::Null) => VerticalAlign::BASELINE,
        Some(value) => match value.as_str()? {
            "baseline" => VerticalAlign::BASELINE,
            "middle" => VerticalAlign::MIDDLE,
            "top" => VerticalAlign::TOP,
            "bottom" => VerticalAlign::BOTTOM,
            "text-top" => VerticalAlign::TEXT_TOP,
            "text-bottom" => VerticalAlign::TEXT_BOTTOM,
            "sub" => VerticalAlign::SUB,
            "super" => VerticalAlign::SUPER,
            _ => return None,
        },
    };
    Some(InlineBox {
        id,
        index,
        width,
        height,
        baseline,
        vertical_align,
    })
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
        let slot = read_box(id as u64, item)?;
        if !text.get(slot.index..)?.starts_with(PLACEHOLDER)
            || inline_boxes
                .last()
                .is_some_and(|previous: &InlineBox| previous.index >= slot.index)
        {
            return None;
        }
        inline_boxes.push(slot);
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

pub(crate) fn read_with_paints<'a>(
    value: &'a UiValue,
    catalog: &RichInlineCatalog,
    bindings: &[Option<&str>],
) -> Option<(RichText, &'a str, Vec<RichTokenPaint>)> {
    let (rich, alt) = read(value)?;
    if !bindings.is_empty() && bindings.len() != rich.inline_boxes.len() {
        return None;
    }
    let mut paints = Vec::new();
    for (slot, name) in rich.inline_boxes.iter().zip(bindings) {
        if let Some(name) = name {
            paints.push(RichTokenPaint {
                slot: slot.id,
                visual: catalog.get(name)?.visual().clone(),
            });
        }
    }
    Some((rich, alt, paints))
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::text::{RichInlineBinding, RichTokenVisual};
    use fret_render::Color;

    fn structured(settings: impl IntoIterator<Item = UiValue>) -> UiValue {
        let row = [UiValue::U64(1), UiValue::F64(20.0), UiValue::F64(12.0)]
            .into_iter()
            .chain(settings)
            .collect::<Vec<_>>();
        UiValue::Object(
            [
                ("@rich-text".into(), UiValue::Str("a\u{fffc}b".into())),
                ("alt".into(), UiValue::Str("a Map b".into())),
                (
                    "boxes".into(),
                    UiValue::List([UiValue::List(row.into())].into()),
                ),
            ]
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>()
            .into(),
        )
    }

    #[test]
    fn structured_inline_boxes_accept_legacy_and_extended_placement() {
        let (legacy, _) = read(&structured([])).unwrap();
        assert_eq!(legacy.inline_boxes[0].baseline, None);
        assert_eq!(
            legacy.inline_boxes[0].vertical_align,
            VerticalAlign::BASELINE
        );
        let only_baseline = structured([UiValue::F64(7.0)]);
        assert_eq!(
            read(&only_baseline).unwrap().0.inline_boxes[0].baseline,
            Some(7.0)
        );
        let only_align = structured([UiValue::Null, UiValue::Str("bottom".into())]);
        assert_eq!(
            read(&only_align).unwrap().0.inline_boxes[0].vertical_align,
            VerticalAlign::BOTTOM
        );
        let extended = structured([UiValue::F64(8.5), UiValue::Str("middle".into())]);
        let mut catalog = RichInlineCatalog::default();
        catalog.register(
            "map",
            RichInlineBinding::new(
                [20.0, 12.0],
                "Map",
                RichTokenVisual::Keycap {
                    caption: "M".into(),
                    fill: Color::BLACK,
                    ink: Color::WHITE,
                },
            )
            .unwrap(),
        );
        let (rich, alt, paints) = read_with_paints(&extended, &catalog, &[Some("map")]).unwrap();
        assert_eq!(rich.inline_boxes[0].baseline, Some(8.5));
        assert_eq!(rich.inline_boxes[0].vertical_align, VerticalAlign::MIDDLE);
        assert_eq!((alt, paints[0].slot), ("a Map b", 0));
        assert!(read_with_paints(&extended, &catalog, &[Some("missing")]).is_none());
        assert!(read_with_paints(&extended, &catalog, &[None, None]).is_none());
        for invalid in [
            structured([UiValue::F64(f64::NAN)]),
            structured([UiValue::F64(f64::MAX)]),
            structured([UiValue::Null, UiValue::Str("unknown".into())]),
            structured([UiValue::Null, UiValue::Null, UiValue::Null]),
        ] {
            assert!(!valid_structured(&invalid));
        }
    }

    #[cfg(feature = "source")]
    #[test]
    fn mounted_structured_inline_bindings_update_paint_without_relayout() {
        use fret_core::{DirtyFlags, UiTree};

        let bundle = crate::runtime::FretBundle::compile_single_module(
            "@fret(1)\nexport component Main() { rich_text &label(rich([span(\"Open\")])) }",
        )
        .unwrap();
        let mut tree = UiTree::new();
        let mut store = crate::DataStore::new();
        let mount = bundle
            .mount("Main", &mut tree, &mut store, Default::default())
            .unwrap();
        let node = mount.named_node("label").unwrap();
        let value = structured([UiValue::I64(7)]);
        let keycap = |caption: &str| RichTokenVisual::Keycap {
            caption: caption.into(),
            fill: Color::BLACK,
            ink: Color::WHITE,
        };
        let mut catalog = RichInlineCatalog::default();
        catalog.register(
            "map",
            RichInlineBinding::new([20.0, 12.0], "Map", keycap("M")).unwrap(),
        );
        assert!(
            mount
                .set_structured_rich_text(&mut tree, node, &value, &catalog, &[Some("map")])
                .unwrap()
        );
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("a Map b")
        );
        tree.clear_dirty();
        assert!(catalog.set_visual("map", keycap("View")));
        assert!(
            mount
                .set_structured_rich_text(&mut tree, node, &value, &catalog, &[Some("map")])
                .unwrap()
        );
        assert_eq!(tree.dirty_flags(node), DirtyFlags::PAINT);
    }
}
