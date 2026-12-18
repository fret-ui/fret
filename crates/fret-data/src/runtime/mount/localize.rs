//! Projects the verified catalog into the same scratch writer as formatted strings.

use std::fmt::Write;

use fret_core::text::{RichInlineBinding, RichToken};
use fret_loader::{SafeBytes, SectionKind};

use super::{
    DataStore, FretBundle,
    rom::{ReadRecord, Reader},
    vm::{LocaleRequest, Localized, TextScratch, ValueRef},
};

impl crate::i18n::InputPrompt {
    /// Uses a catalog binding's logical dimensions and accessible label for an input prompt.
    /// Apply its baseline, alignment, and visual to the mounted inline slot with
    /// [`fret_core::UiTree::bind_rich_inline_slot`].
    pub fn from_inline_binding(binding: &RichInlineBinding) -> Self {
        let token = binding.token(0);
        let [width, height] = token.size();
        Self {
            width,
            height,
            alt: token.alt().into(),
        }
    }
}

pub(super) fn format(
    bundle: &FretBundle,
    store: &DataStore,
    input_roles: &[(smol_str::SmolStr, fret_core::SeatId)],
    presentation_seat: fret_core::SeatId,
    request: LocaleRequest<'_>,
    writer: &mut TextScratch<'_, '_>,
) -> Option<Localized> {
    let locale = store.catalog_locale();
    if request.key == u16::MAX {
        let args = request.args?;
        let action = args.field(0)?.as_text()?;
        let seat = if let Some(seat) = args.field(1) {
            let role = writer.resolve(seat.as_text()?)?;
            input_roles
                .iter()
                .find_map(|(name, seat)| (name == role).then_some(*seat))?
        } else {
            presentation_seat
        };
        let (family, engaged) = writer.prompt_profile(seat);
        let prompt = store
            .localizer()?
            .input_prompt(writer.resolve(action)?, family, engaged)?;
        let size = [prompt.width, prompt.height];
        if !RichToken::valid_metadata(size, &prompt.alt) {
            return None;
        }
        writer.write_str(&prompt.alt).ok()?;
        return Some(Localized::Prompt(size));
    }
    let group = group(bundle, request.key, locale)?;
    pattern(bundle, group, request, writer, 0)?;
    if request.inline.is_some() {
        Some(Localized::Rich)
    } else {
        Some(Localized::Text)
    }
}

struct Pattern<'a> {
    text: &'a [u8],
    locale: &'a str,
}

fn group<'a>(bundle: &'a FretBundle, key: u16, locale: Option<&str>) -> Option<Pattern<'a>> {
    let mut reader = Reader::new(bundle.section(SectionKind::I18nCatalog)?);
    let header = reader.record(16).ok()?;
    let group_count = header.count(0).ok()?;
    let offsets = reader.take(group_count, 4).ok()?;
    let start = offsets.count(usize::from(key) * 4).ok()?;
    reader.take(start, 1).ok()?;
    let header = reader.record(12).ok()?;
    reader
        .take(
            usize::from(header.short(6).ok()?) + usize::from(header.short(8).ok()?),
            4,
        )
        .ok()?;
    let mut selected = None;
    let mut fallback = None;
    for _ in 0..header.short(4).ok()? {
        let row = reader.record(8).ok()?;
        let language = bundle.string(row.word(0).ok()?)?;
        let bytes = reader.take(row.count(4).ok()?, 1).ok()?.0;
        let candidate = Pattern {
            text: bytes,
            locale: language,
        };
        if locale.is_some_and(|locale| language.eq_ignore_ascii_case(locale)) {
            return Some(candidate);
        }
        if selected.is_none()
            && locale.is_some_and(|locale| primary(language).eq_ignore_ascii_case(primary(locale)))
        {
            selected = Some(Pattern {
                text: bytes,
                locale: language,
            });
        }
        if fallback.is_none() {
            fallback = Some(candidate);
        }
    }
    selected.or(fallback)
}

fn primary(locale: &str) -> &str {
    locale.split('-').next().unwrap_or_default()
}

fn pattern(
    bundle: &FretBundle,
    current: Pattern<'_>,
    request: LocaleRequest<'_>,
    writer: &mut TextScratch<'_, '_>,
    depth: u8,
) -> Option<()> {
    if depth > 16 {
        return None;
    }
    let mut reader = Reader::new(current.text);
    for _ in 0..reader.record(2).ok()?.short(0).ok()? {
        match reader.record(1).ok()?.byte(0).ok()? {
            1 => {
                let text = bundle.string(reader.record(4).ok()?.word(0).ok()?)?;
                writer.write_str(text).ok()?;
            }
            2 => {
                let ordinal = reader.record(2).ok()?.short(0).ok()?;
                write_value(request.args?.field(usize::from(ordinal))?, writer)?;
            }
            3 => {
                let ordinal = reader.record(2).ok()?.short(0).ok()?;
                let fallback = read_pattern(&mut reader)?;
                if request
                    .inline
                    .and_then(|record| record.field(usize::from(ordinal)))
                    .is_some()
                {
                    writer.push_inline(ordinal).ok()?;
                } else if !fallback.is_empty() {
                    pattern(
                        bundle,
                        Pattern {
                            text: fallback,
                            locale: current.locale,
                        },
                        request,
                        writer,
                        depth + 1,
                    )?;
                }
            }
            4 => {
                let select = reader.record(6).ok()?;
                let value = request.args?.field(usize::from(select.short(0).ok()?))?;
                let variant = choose(bundle, &mut reader, select, value, current.locale, writer)?;
                pattern(
                    bundle,
                    Pattern {
                        text: variant,
                        locale: current.locale,
                    },
                    request,
                    writer,
                    depth + 1,
                )?;
            }
            _ => return None,
        }
    }
    reader.done().ok()
}

fn read_pattern<'a>(reader: &mut Reader<'a>) -> Option<&'a [u8]> {
    let len = reader.record(4).ok()?.count(0).ok()?;
    Some(reader.take(len, 1).ok()?.0)
}

fn write_value(value: ValueRef<'_>, writer: &mut TextScratch<'_, '_>) -> Option<()> {
    if let Some(text) = value.as_text() {
        return writer.push_text(text).ok();
    }
    if let Some(value) = value.as_i64() {
        return write!(writer, "{value}").ok();
    }
    if let Some(value) = value.as_u64() {
        return write!(writer, "{value}").ok();
    }
    if let Some(value) = value.as_f64() {
        return write!(writer, "{value}").ok();
    }
    write!(writer, "{}", value.as_bool()?).ok()
}

fn choose<'a>(
    bundle: &FretBundle,
    reader: &mut Reader<'a>,
    select: SafeBytes<'_>,
    value: ValueRef<'_>,
    locale: &str,
    writer: &TextScratch<'_, '_>,
) -> Option<&'a [u8]> {
    let number = value
        .as_f64()
        .or_else(|| value.as_i64().map(|x| x as f64))
        .or_else(|| value.as_u64().map(|x| x as f64));
    let keyword = value
        .as_text()
        .and_then(|text| writer.resolve(text))
        .or_else(|| {
            value
                .as_bool()
                .map(|value| if value { "true" } else { "false" })
        });
    let default = select.short(4).ok()?;
    let mut best = None;
    let mut rank = 0;
    for index in 0..select.short(2).ok()? {
        let next_rank = match reader.record(1).ok()?.byte(0).ok()? {
            0 => {
                let label = bundle.string(reader.record(4).ok()?.word(0).ok()?)?;
                if keyword == Some(label) || number.is_some_and(|n| cardinal(locale, n) == label) {
                    2
                } else {
                    0
                }
            }
            1 => {
                let exact = f64::from_bits(reader.record(8).ok()?.quad(0).ok()?);
                if number == Some(exact) { 3 } else { 0 }
            }
            _ => return None,
        }
        .max(u8::from(index == default));
        let body = read_pattern(reader)?;
        if next_rank > rank {
            best = Some(body);
            rank = next_rank;
        }
    }
    best
}

fn cardinal(locale: &str, number: f64) -> &'static str {
    let n = number.abs();
    if n.fract() != 0.0 {
        return "other";
    }
    match primary(locale) {
        "fr" | "pt" if n <= 1.0 => "one",
        "ar" => match n {
            0.0 => "zero",
            1.0 => "one",
            2.0 => "two",
            _ if (3.0..=10.0).contains(&(n % 100.0)) => "few",
            _ if (11.0..=99.0).contains(&(n % 100.0)) => "many",
            _ => "other",
        },
        "ru" | "uk" => match (n % 10.0, n % 100.0) {
            (1.0, v) if v != 11.0 => "one",
            (a, b) if (2.0..=4.0).contains(&a) && !(12.0..=14.0).contains(&b) => "few",
            _ => "many",
        },
        "ja" | "ko" | "zh" => "other",
        _ if n == 1.0 => "one",
        _ => "other",
    }
}

#[cfg(all(test, feature = "source"))]
mod tests {
    use std::sync::Arc;

    use fret_compiler::{CompileOptions, MemoryPackageFs};
    use fret_core::{
        DirtyFlags, NodeKind, UiTree,
        layout::Direction,
        text::{RichTokenVisual, VerticalAlign},
    };
    use fret_render::Color;

    use crate::{
        i18n::{InputPrompt, L10nRequest, Localizer},
        runtime::BundleMountOptions,
    };

    use super::*;

    struct Prompts(RichInlineBinding);

    impl Localizer for Prompts {
        fn revision(&self) -> u64 {
            0
        }
        fn locale(&self) -> &str {
            "en"
        }
        fn direction(&self) -> Direction {
            Direction::Ltr
        }
        fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
            false
        }
        fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
            (action == "accept").then(|| InputPrompt::from_inline_binding(&self.0))
        }
    }

    fn binding(width: f32, alt: &str) -> RichInlineBinding {
        RichInlineBinding::new(
            [width, 12.0],
            alt,
            RichTokenVisual::Keycap {
                caption: alt.into(),
                fill: Color::BLACK,
                ink: Color::WHITE,
            },
        )
        .unwrap()
        .with_baseline(7.0)
        .unwrap()
        .with_vertical_align(VerticalAlign::MIDDLE)
    }

    #[test]
    fn localized_prompt_reuses_bound_placement_until_dimensions_change() {
        let mut files = MemoryPackageFs::new();
        files.insert_text("fret.toml", "[package]\nname = 'prompts'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\n");
        files.insert_text(
            "locales/en.ftl",
            "prompt = Press <span data-l10n-name=\"accept\"/> to open\n",
        );
        files.insert_text(
            "main.fret",
            r#"@fret(1)
action accept()
export component Main() {
    rich_text &label(t("prompt", inline: { accept: input_prompt(accept) }))
}
"#,
        );
        let bundle =
            FretBundle::compile_package(&files, "", None, &CompileOptions::default()).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let first = binding(18.0, "A");
        store.set_localizer(Some(Box::new(Prompts(first.clone()))));
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        let node = mount.named_node("label").unwrap();
        assert!(tree.bind_rich_inline_slot(node, 0, &first).unwrap());
        let Some(NodeKind::RichText(initial)) = tree.kind(node) else {
            panic!("rich prompt")
        };
        let initial = Arc::clone(initial);
        assert_eq!(initial.inline_boxes[0].baseline, Some(7.0));
        assert_eq!(
            initial.inline_boxes[0].vertical_align,
            VerticalAlign::MIDDLE
        );
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Press A to open")
        );

        tree.clear_dirty();
        let second = binding(18.0, "Cross");
        store.set_localizer(Some(Box::new(Prompts(second.clone()))));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(
            matches!(tree.kind(node), Some(NodeKind::RichText(current)) if Arc::ptr_eq(current, &initial))
        );
        assert!(!tree.dirty_flags(node).contains(DirtyFlags::LAYOUT));
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Press Cross to open")
        );
        tree.clear_dirty();
        assert!(tree.bind_rich_inline_slot(node, 0, &second).unwrap());
        assert_eq!(tree.dirty_flags(node), DirtyFlags::PAINT);

        tree.clear_dirty();
        let third = binding(24.0, "Enter");
        store.set_localizer(Some(Box::new(Prompts(third.clone()))));
        mount.flush(&mut tree, &mut store).unwrap();
        assert!(tree.dirty_flags(node).contains(DirtyFlags::LAYOUT));
        assert!(tree.bind_rich_inline_slot(node, 0, &third).unwrap());
        let Some(NodeKind::RichText(resized)) = tree.kind(node) else {
            panic!("rich prompt")
        };
        assert!(!initial.same_shape(resized));
        assert_eq!(resized.inline_boxes[0].width, 24.0);
        assert_eq!(resized.inline_boxes[0].baseline, Some(7.0));
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Press Enter to open")
        );
    }

    #[test]
    fn reordered_translation_preserves_named_inline_slot_identity_and_placement() {
        use fret_core::{
            layout::{LayoutPass, ViewportMetrics},
            paint::{PaintCache, extract_draw_list},
            text::{MirrorPolicy, TextLayoutCache},
        };
        use fret_render::{DrawCmd, DrawList, TextureId, UvRect};

        struct PairPrompts {
            locale: &'static str,
            accept: RichInlineBinding,
            cancel: RichInlineBinding,
        }

        impl Localizer for PairPrompts {
            fn revision(&self) -> u64 {
                0
            }
            fn locale(&self) -> &str {
                self.locale
            }
            fn direction(&self) -> Direction {
                Direction::Ltr
            }
            fn format(&self, _: &L10nRequest<'_>, _: &mut String) -> bool {
                false
            }
            fn input_prompt(&self, action: &str, _: &str, _: bool) -> Option<InputPrompt> {
                match action {
                    "accept" => Some(InputPrompt::from_inline_binding(&self.accept)),
                    "cancel" => Some(InputPrompt::from_inline_binding(&self.cancel)),
                    _ => None,
                }
            }
        }

        let sprite_binding = |texture: u32, alt: &str, baseline: f32, align: VerticalAlign| {
            RichInlineBinding::new(
                [18.0, 12.0],
                alt,
                RichTokenVisual::Sprite {
                    texture: TextureId(texture),
                    uv: UvRect::FULL,
                    tint: Color::WHITE,
                    mirror: MirrorPolicy::None,
                    hold: None,
                },
            )
            .unwrap()
            .with_baseline(baseline)
            .unwrap()
            .with_vertical_align(align)
        };

        let mut files = MemoryPackageFs::new();
        files.insert_text(
            "fret.toml",
            "[package]\nname = 'prompts'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[i18n]\ncanonical = 'locales/en.ftl'\nlocales = ['ja']\n",
        );
        files.insert_text(
            "locales/en.ftl",
            "prompt = Press <span data-l10n-name=\"accept\"/> or <span data-l10n-name=\"cancel\"/>\n",
        );
        files.insert_text(
            "locales/ja.ftl",
            "prompt = <span data-l10n-name=\"cancel\"/> か <span data-l10n-name=\"accept\"/> を押す\n",
        );
        files.insert_text(
            "main.fret",
            r#"@fret(1)
action accept()
action cancel()
export component Main() {
    rich_text &label(t("prompt", inline: { accept: input_prompt(accept), cancel: input_prompt(cancel) }))
}
"#,
        );
        let bundle =
            FretBundle::compile_package(&files, "", None, &CompileOptions::default()).unwrap();
        let accept = sprite_binding(1, "Confirm", 6.0, VerticalAlign::TOP);
        let cancel = sprite_binding(2, "Back", 9.5, VerticalAlign::MIDDLE);

        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        store.set_localizer(Some(Box::new(PairPrompts {
            locale: "en",
            accept: accept.clone(),
            cancel: cancel.clone(),
        })));
        let mut mount = bundle
            .mount("Main", &mut tree, &mut store, BundleMountOptions::default())
            .unwrap();
        let node = mount.named_node("label").unwrap();
        let Some(NodeKind::RichText(english)) = tree.kind(node) else {
            panic!("rich prompt")
        };
        assert_eq!(english.inline_boxes.len(), 2);
        let accept_slot = english.inline_boxes[0].id;
        let cancel_slot = english.inline_boxes[1].id;
        assert_eq!((accept_slot, cancel_slot), (0, 1));
        assert!(
            tree.bind_rich_inline_slot(node, accept_slot, &accept)
                .unwrap()
        );
        assert!(
            tree.bind_rich_inline_slot(node, cancel_slot, &cancel)
                .unwrap()
        );
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Press Confirm or Back")
        );

        let mut text = TextLayoutCache::new();
        let mut paint_cache = PaintCache::new();
        let mut sprite_x = |tree: &mut UiTree, texture: TextureId| {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([320.0, 64.0])).with_text(&mut text, 1.0),
            );
            let mut draw = DrawList::new();
            extract_draw_list(tree, node, &mut text, &mut paint_cache, 1.0, &mut draw);
            draw.commands()
                .iter()
                .find_map(|cmd| match *cmd {
                    DrawCmd::Sprite {
                        texture: id,
                        bounds,
                        ..
                    } if id == texture => Some(bounds.x),
                    _ => None,
                })
                .unwrap()
        };
        assert!(sprite_x(&mut tree, TextureId(1)) < sprite_x(&mut tree, TextureId(2)));

        store.set_localizer(Some(Box::new(PairPrompts {
            locale: "ja",
            accept: accept.clone(),
            cancel: cancel.clone(),
        })));
        mount.flush(&mut tree, &mut store).unwrap();

        let Some(NodeKind::RichText(japanese)) = tree.kind(node) else {
            panic!("rich prompt")
        };
        assert_eq!(japanese.inline_boxes.len(), 2);
        assert_eq!(japanese.inline_boxes[0].id, cancel_slot);
        assert_eq!(japanese.inline_boxes[0].baseline, Some(9.5));
        assert_eq!(
            japanese.inline_boxes[0].vertical_align,
            VerticalAlign::MIDDLE
        );
        assert_eq!(japanese.inline_boxes[1].id, accept_slot);
        assert_eq!(japanese.inline_boxes[1].baseline, Some(6.0));
        assert_eq!(japanese.inline_boxes[1].vertical_align, VerticalAlign::TOP);
        assert_eq!(
            tree.semantic_node(node).unwrap().label.as_deref(),
            Some("Back か Confirm を押す")
        );
        let paints = tree
            .text_style(node)
            .and_then(|style| style.inline_token_paints.as_deref())
            .unwrap();
        assert_eq!(
            paints
                .iter()
                .find(|paint| paint.slot == accept_slot)
                .map(|paint| &paint.visual),
            Some(accept.visual())
        );
        assert_eq!(
            paints
                .iter()
                .find(|paint| paint.slot == cancel_slot)
                .map(|paint| &paint.visual),
            Some(cancel.visual())
        );
        assert!(sprite_x(&mut tree, TextureId(2)) < sprite_x(&mut tree, TextureId(1)));
    }
}
