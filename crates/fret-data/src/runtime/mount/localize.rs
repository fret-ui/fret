//! Projects the verified catalog into the same scratch writer as formatted strings.

use std::{cell::Cell, collections::VecDeque, fmt::Write, sync::Arc};

use fret_core::text::{RichInlineBinding, RichToken};
use fret_loader::{SafeBytes, SectionKind};
use smol_str::SmolStr;

use crate::{
    i18n::{L10nRequest, LocalizedPart, Localizer},
    value::UiValue,
};

use super::{
    DataStore, FretBundle,
    rom::{ReadRecord, Reader},
    vm::{LocaleRequest, Localized, Text, TextScratch, ValueRef},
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
    let group = Group::read(bundle, request.key)?;
    if let Some(localizer) = store.localizer() {
        let intercepted = LOCALIZATION_SCRATCH.with(|cache| {
            let mut scratch = cache.take();
            let result = scratch.format(bundle, &group, localizer, request, writer);
            cache.set(scratch);
            result
        });
        if let Some(output) = intercepted? {
            return Some(output);
        }
    }
    pattern(bundle, group.pattern(bundle, locale)?, request, writer, 0)?;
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

struct Group<'a> {
    key: &'a str,
    domain: Option<&'a str>,
    arg_names: SafeBytes<'a>,
    inline_names: SafeBytes<'a>,
    rows: &'a [u8],
    locale_count: u16,
}

impl<'a> Group<'a> {
    fn read(bundle: &'a FretBundle, key: u16) -> Option<Self> {
        let section = bundle.section(SectionKind::I18nCatalog)?;
        let mut reader = Reader::new(section);
        let group_count = reader.record(16).ok()?.count(0).ok()?;
        let offsets = reader.take(group_count, 4).ok()?;
        let start = offsets.count(usize::from(key) * 4).ok()?;
        reader.take(start, 1).ok()?;
        let header = reader.record(16).ok()?;
        let domain = match header.word(12).ok()? {
            u32::MAX => None,
            id => Some(bundle.string(id)?),
        };
        let arg_names = reader.take(usize::from(header.short(6).ok()?), 4).ok()?;
        let inline_names = reader.take(usize::from(header.short(8).ok()?), 4).ok()?;
        Some(Self {
            key: bundle.string(header.word(0).ok()?)?,
            domain,
            arg_names,
            inline_names,
            rows: section.get(
                16 + group_count * 4
                    + start
                    + 16
                    + arg_names.as_bytes().len()
                    + inline_names.as_bytes().len()..,
            )?,
            locale_count: header.short(4).ok()?,
        })
    }

    fn pattern(&self, bundle: &'a FretBundle, locale: Option<&str>) -> Option<Pattern<'a>> {
        let mut reader = Reader::new(self.rows);
        let mut selected = None;
        let mut fallback = None;
        for _ in 0..self.locale_count {
            let row = reader.record(8).ok()?;
            let language = bundle.string(row.word(0).ok()?)?;
            let bytes = reader.take(row.count(4).ok()?, 1).ok()?.as_bytes();
            let candidate = Pattern {
                text: bytes,
                locale: language,
            };
            if locale.is_some_and(|locale| language.eq_ignore_ascii_case(locale)) {
                return Some(candidate);
            }
            if selected.is_none()
                && locale
                    .is_some_and(|locale| primary(language).eq_ignore_ascii_case(primary(locale)))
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
}

#[derive(Default)]
struct LocalizerScratch {
    catalog_text: CatalogText,
    names: Vec<SmolStr>,
    values: Vec<UiValue>,
    inline: Vec<SmolStr>,
    text: String,
    parts: Vec<LocalizedPart>,
}

thread_local! {
    static LOCALIZATION_SCRATCH: Cell<LocalizerScratch> = Cell::new(LocalizerScratch::default());
}

// Keep a bounded working set of immutable names and literals. Matching owned text
// by content allows reuse across bundles whose ROM offsets are unrelated.
#[derive(Default)]
struct CatalogText {
    recent: VecDeque<Arc<str>>,
    bytes: usize,
}

impl CatalogText {
    fn share(&mut self, text: &str) -> Arc<str> {
        const MAX_ENTRIES: usize = 64;
        const MAX_BYTES: usize = 64 * 1024;

        if text.len() > MAX_BYTES {
            return Arc::from(text);
        }
        if let Some(index) = self.recent.iter().position(|value| value.as_ref() == text)
            && let Some(shared) = self.recent.remove(index)
        {
            self.recent.push_front(Arc::clone(&shared));
            return shared;
        }

        while self.recent.len() == MAX_ENTRIES || self.bytes + text.len() > MAX_BYTES {
            let Some(evicted) = self.recent.pop_back() else {
                break;
            };
            self.bytes -= evicted.len();
        }
        let shared: Arc<str> = Arc::from(text);
        self.bytes += text.len();
        self.recent.push_front(Arc::clone(&shared));
        shared
    }
}

impl LocalizerScratch {
    fn format(
        &mut self,
        bundle: &FretBundle,
        group: &Group<'_>,
        localizer: &dyn Localizer,
        request: LocaleRequest<'_>,
        writer: &mut TextScratch<'_, '_>,
    ) -> Option<Option<Localized>> {
        read_names(
            bundle,
            group.arg_names,
            &mut self.names,
            &mut self.catalog_text,
        )?;
        read_names(
            bundle,
            group.inline_names,
            &mut self.inline,
            &mut self.catalog_text,
        )?;
        self.values.resize_with(self.names.len(), UiValue::default);
        for (index, value) in self.values.iter_mut().enumerate() {
            let field = request.args?.field(index)?;
            if let Some(text) = field.as_text() {
                if let Text::Shared(shared) | Text::InlineShared { text: shared, .. } = text {
                    *value = UiValue::Str(Arc::clone(shared));
                    continue;
                }
                let resolved = writer.resolve(text)?;
                if !matches!(value, UiValue::Str(previous) if previous.as_ref() == resolved) {
                    *value = UiValue::Str(match text {
                        Text::Ref(reference)
                        | Text::InlineRef {
                            text: reference, ..
                        } if !reference.is_scratch() => self.catalog_text.share(resolved),
                        _ => Arc::from(resolved),
                    });
                }
            } else {
                *value = if let Some(value) = field.as_i64() {
                    UiValue::I64(value)
                } else if let Some(value) = field.as_u64() {
                    UiValue::U64(value)
                } else if let Some(value) = field.as_f64() {
                    UiValue::F64(value)
                } else {
                    UiValue::Bool(field.as_bool()?)
                };
            }
        }
        let (key, attr) = group
            .key
            .split_once('.')
            .map_or((group.key, None), |(key, attr)| (key, Some(attr)));
        let req = L10nRequest {
            key,
            attr,
            domain: group.domain,
            context: None,
            plural: None,
            names: &self.names,
            values: &self.values,
        };
        if request.inline.is_none() {
            self.text.clear();
            if !localizer.format(&req, &mut self.text) {
                return Some(None);
            }
            writer.write_str(&self.text).ok()?;
            return Some(Some(Localized::Text));
        }
        self.parts.clear();
        if !localizer.format_inline(&req, &self.inline, &mut self.parts)
            || self.parts.iter().any(
                |part| matches!(part, LocalizedPart::Inline(name) if !self.inline.contains(name)),
            )
        {
            return Some(None);
        }
        for part in &self.parts {
            match part {
                LocalizedPart::Text(text) => writer.write_str(text).ok()?,
                LocalizedPart::Inline(name) => {
                    let ordinal = self.inline.iter().position(|candidate| candidate == name)?;
                    writer.push_inline(u16::try_from(ordinal).ok()?).ok()?;
                }
            }
        }
        Some(Some(Localized::Rich))
    }
}

fn read_names(
    bundle: &FretBundle,
    ids: SafeBytes<'_>,
    names: &mut Vec<SmolStr>,
    catalog_text: &mut CatalogText,
) -> Option<()> {
    let len = ids.as_bytes().len() / 4;
    names.resize_with(len, SmolStr::default);
    for (index, name) in names.iter_mut().enumerate() {
        let text = bundle.string(ids.word(index * 4).ok()?)?;
        if name != text {
            *name = if text.len() <= SmolStr::INLINE_CAP {
                SmolStr::new(text)
            } else {
                SmolStr::from(catalog_text.share(text))
            };
        }
    }
    Some(())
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
    Some(reader.take(len, 1).ok()?.as_bytes())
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
