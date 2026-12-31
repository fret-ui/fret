//! Host-provided Fluent catalogs for Fret's declarative localization bindings.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod cldr;

mod inline;
mod number;
mod pattern;

use std::{cell::Cell, collections::HashMap, fmt, iter, slice, sync::Arc};

use fluent_bundle::{
    FluentArgs, FluentError, FluentResource, FluentValue, concurrent::FluentBundle,
};
use fluent_langneg::{NegotiationStrategy, negotiate_languages};
use fluent_syntax::{ast, parser::ParserError};
use fret_core::Direction;
use fret_data::{
    UiValue,
    i18n::{L10nRequest, LocalizedPart, Localizer},
};
use intl_memoizer::concurrent::IntlLangMemoizer;
use intl_pluralrules::{PluralRuleType, PluralRules};
use smol_str::SmolStr;
use thiserror::Error;
use unic_langid::{CharacterDirection, LanguageIdentifier, LanguageIdentifierError};

pub use number::{FluentInteger, FluentUnsignedInteger};

use inline::{Parts, resolver as inline_resolver};
use number::resolver::{add_number_helpers, rewrite_numbers};
use number::{MAX_FRACTION_DIGITS, Number, NumberRules, number_function};
use pattern::{Argument, Pattern, RenderOptions, invalid_fraction_option};

/// Formats a Fluent placeable, or returns `None` to use the default formatting.
pub type Formatter = fn(&FluentValue<'_>, &IntlLangMemoizer) -> Option<String>;

// Fluent's formatter hook takes a function pointer. The render scope supplies the
// catalog's callback and restores it when a nested render returns.
thread_local! {
    static ACTIVE_FORMATTER: Cell<Option<Formatter>> = const { Cell::new(None) };
    static INLINE_TEXT: Cell<String> = const { Cell::new(String::new()) };
}

struct FormatterScope(Option<Formatter>);

impl FormatterScope {
    fn enter(formatter: Option<Formatter>) -> Self {
        Self(ACTIVE_FORMATTER.replace(formatter))
    }
}

impl Drop for FormatterScope {
    fn drop(&mut self) {
        ACTIVE_FORMATTER.set(self.0);
    }
}

fn format_placeable(value: &FluentValue<'_>, memoizer: &IntlLangMemoizer) -> Option<String> {
    if let Some(formatted) = ACTIVE_FORMATTER
        .get()
        .and_then(|format| format(value, memoizer))
    {
        return Some(formatted);
    }
    match value {
        FluentValue::Number(number) => Some(Number::Float(number.value).format(&number.options)),
        _ => None,
    }
}

type MissingKeyHandler = dyn Fn(&str, Option<&str>) + Send + Sync;
type PatternUpdates = Vec<(Box<str>, Option<CompiledMessage>)>;

struct PreparedResource {
    plain: FluentResource,
    inline: Option<FluentResource>,
    updates: PatternUpdates,
}

#[derive(Default)]
struct Message<'a> {
    key: &'a str,
    attr: Option<&'a str>,
    domain: Option<&'a str>,
    context: Option<&'a str>,
    plural: Option<&'a UiValue>,
}

/// A failure while loading a catalog. Resource indices are zero-based.
#[derive(Debug, Error)]
pub enum CatalogError {
    /// The supplied locale could not be parsed as a language identifier.
    #[error("invalid Fluent locale `{locale}`")]
    Locale {
        /// Original locale string supplied by the host.
        locale: String,
        /// Language identifier parser error.
        #[source]
        source: LanguageIdentifierError,
    },
    /// A resource contains invalid Fluent syntax.
    #[error("invalid FTL in resource {index} for `{locale}` ({errors:?})")]
    Parse {
        /// Locale of the catalog being loaded.
        locale: String,
        /// Position of the malformed resource in the input sequence.
        index: usize,
        /// Syntax errors reported by the Fluent parser.
        errors: Vec<ParserError>,
    },
    /// The bundle rejected a parsed resource, for example due to duplicate entries.
    #[error("could not register resource {index} for `{locale}` ({errors:?})")]
    Resource {
        /// Locale of the receiving bundle.
        locale: String,
        /// Position of the rejected resource in the input sequence.
        index: usize,
        /// Registration errors reported by the bundle.
        errors: Vec<FluentError>,
    },
    /// No usable plural rules could be loaded for the catalog.
    #[error("could not load plural rules for `{locale}` ({reason})")]
    PluralRules {
        /// Locale used to look up the plural rules.
        locale: String,
        /// Reason the rules could not be initialized.
        reason: &'static str,
    },
    /// A message needs [`FluentCatalog::with_full_resolver`] to evaluate its pattern.
    #[error(
        "Fluent message `{key}` in resource {index} uses a pattern that requires the full resolver"
    )]
    UnsupportedPattern {
        /// Identifier of the message that requires full resolution.
        key: String,
        /// Position of the resource containing the message.
        index: usize,
    },
    /// A `NUMBER` fraction digit option is outside the supported integer range of 0 to 20.
    #[error(
        "Fluent entry `{key}` in resource {index}: NUMBER option `{option}` must be an integer from 0 to {MAX_FRACTION_DIGITS}"
    )]
    InvalidFractionDigits {
        /// Identifier of the message or term containing the call.
        key: String,
        /// Position of the resource containing the call.
        index: usize,
        /// Name of the invalid `NUMBER` option.
        option: &'static str,
    },
    /// The host tried to register a function without enabling the full resolver.
    #[error("host functions require a catalog constructed with `with_full_resolver`")]
    ResolverDisabled,
    /// Fluent rejected a function or other bundle registration.
    #[error(transparent)]
    Fluent(#[from] FluentError),
}

/// An unsuccessful formatting request after all catalogs have been tried.
#[derive(Debug, Error)]
pub enum FormatError<'a> {
    /// No catalog supplied a value for the requested message or attribute.
    #[error("Fluent message or attribute not found")]
    MissingPattern,
    /// The pattern references a variable absent from the supplied arguments.
    #[error("missing Fluent argument `${0}`")]
    MissingArgument(&'a str),
    /// The pattern calls `NUMBER` while number formatting is disabled.
    #[error("Fluent function `NUMBER` is not available")]
    MissingNumberFunction,
    /// The full resolver reported errors while evaluating a pattern.
    #[error("Fluent resolution failed in `{locale}` ({errors:?})")]
    Resolve {
        /// Locale of the catalog that reported the failure.
        locale: &'a str,
        /// Errors collected during Fluent resolution.
        errors: Vec<FluentError>,
    },
    /// The output writer rejected formatted text.
    #[error(transparent)]
    Write(#[from] fmt::Error),
}

/// Parsed FTL resources and formatters for one locale.
pub struct FluentCatalog {
    locale: String,
    direction: Direction,
    bundle: FluentBundle<FluentResource>,
    inline_bundle: Option<FluentBundle<FluentResource>>,
    use_isolating: bool,
    number_enabled: bool,
    formatter: Option<Formatter>,
    rules: NumberRules,
    resource_count: usize,
    patterns: HashMap<Box<str>, CompiledMessage>,
}

impl fmt::Debug for FluentCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FluentCatalog")
            .field("locale", &self.locale)
            .field("direction", &self.direction)
            .finish_non_exhaustive()
    }
}

impl FluentCatalog {
    /// Compiles FTL messages for allocation-free formatting into caller-reserved output.
    /// Text, literals, variables, `NUMBER` and simple selects are supported.
    pub fn new(
        locale: &str,
        sources: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, CatalogError> {
        Self::load(locale, sources, false)
    }

    /// Enables Fluent's upstream resolver, which can allocate for references and functions.
    pub fn with_full_resolver(
        locale: &str,
        sources: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, CatalogError> {
        Self::load(locale, sources, true)
    }

    fn load(
        locale: &str,
        sources: impl IntoIterator<Item = impl Into<String>>,
        full_resolver: bool,
    ) -> Result<Self, CatalogError> {
        let language: LanguageIdentifier =
            locale.parse().map_err(|source| CatalogError::Locale {
                locale: locale.into(),
                source,
            })?;
        let locale = language.to_string();
        let direction = match language.character_direction() {
            CharacterDirection::RTL => Direction::Rtl,
            _ => Direction::Ltr,
        };
        let rules_for = |kind| {
            plural_rules(&language, kind).map_err(|reason| CatalogError::PluralRules {
                locale: locale.clone(),
                reason,
            })
        };
        let rules = NumberRules {
            cardinal: rules_for(PluralRuleType::CARDINAL)?,
            ordinal: rules_for(PluralRuleType::ORDINAL)?,
        };
        let new_bundle = || -> Result<_, CatalogError> {
            let mut bundle = FluentBundle::new_concurrent(vec![language.clone()]);
            bundle.add_function("NUMBER", number_function)?;
            if full_resolver {
                add_number_helpers(&mut bundle, rules.clone())?;
            }
            bundle.set_formatter(Some(format_placeable));
            Ok(bundle)
        };
        let inline_bundle = if full_resolver {
            // The inline resolver skips slot fallback patterns before Fluent evaluates them.
            let mut bundle = new_bundle()?;
            bundle.set_transform(Some(inline_resolver::track_literal));
            bundle.set_formatter(Some(inline_resolver::format_placeable));
            Some(bundle)
        } else {
            None
        };
        let mut catalog = Self {
            locale,
            direction,
            bundle: new_bundle()?,
            inline_bundle,
            use_isolating: true,
            number_enabled: true,
            formatter: None,
            rules,
            resource_count: 0,
            patterns: HashMap::new(),
        };
        for source in sources {
            let PreparedResource {
                plain,
                inline,
                updates,
            } = catalog.prepare_resource(source.into())?;
            let registration = |errors| CatalogError::Resource {
                locale: catalog.locale.clone(),
                index: catalog.resource_count,
                errors,
            };
            catalog.bundle.add_resource(plain).map_err(registration)?;
            if let Some((bundle, resource)) = catalog.inline_bundle.as_mut().zip(inline) {
                bundle.add_resource(resource).map_err(registration)?;
            }
            catalog.update_patterns(updates);
        }
        Ok(catalog)
    }

    /// Adds FTL, replacing the full value and attribute set of each matching entry.
    /// The catalog is unchanged if parsing or pattern compilation fails.
    pub fn add_resource_overriding(
        &mut self,
        source: impl Into<String>,
    ) -> Result<(), CatalogError> {
        let PreparedResource {
            plain,
            inline,
            updates,
        } = self.prepare_resource(source.into())?;
        self.bundle.add_resource_overriding(plain);
        if let Some((bundle, resource)) = self.inline_bundle.as_mut().zip(inline) {
            bundle.add_resource_overriding(resource);
        }
        self.update_patterns(updates);
        Ok(())
    }

    fn prepare_resource(&self, source: String) -> Result<PreparedResource, CatalogError> {
        let index = self.resource_count;
        let parse = |source| {
            FluentResource::try_new(source).map_err(|(_, errors)| CatalogError::Parse {
                locale: self.locale.clone(),
                index,
                errors,
            })
        };
        let resource = parse(source)?;
        let mut updates = Vec::new();
        for entry in resource.entries() {
            let (key, value, attrs) = match entry {
                ast::Entry::Message(message) => {
                    (message.id.name, message.value.as_ref(), &message.attributes)
                }
                ast::Entry::Term(term) => (term.id.name, Some(&term.value), &term.attributes),
                _ => continue,
            };
            if let Some(option) = value
                .into_iter()
                .chain(attrs.iter().map(|attr| &attr.value))
                .find_map(invalid_fraction_option)
            {
                return Err(CatalogError::InvalidFractionDigits {
                    key: key.into(),
                    index,
                    option,
                });
            }
            let compiled = if let ast::Entry::Message(message) = entry {
                let compiled = CompiledMessage::compile(message);
                if self.inline_bundle.is_none() && !compiled.covers(message) {
                    return Err(CatalogError::UnsupportedPattern {
                        key: key.into(),
                        index,
                    });
                }
                Some(compiled)
            } else {
                None
            };
            updates.push((key.into(), compiled));
        }
        let plain = if self.inline_bundle.is_some()
            && let Some(source) = rewrite_numbers(&resource)
        {
            parse(source)?
        } else {
            resource
        };
        let inline = self
            .inline_bundle
            .as_ref()
            .map(|_| parse(inline_resolver::source_for_inline(plain.source())))
            .transpose()?;
        Ok(PreparedResource {
            plain,
            inline,
            updates,
        })
    }

    fn update_patterns(&mut self, updates: PatternUpdates) {
        for (key, message) in updates {
            self.number_enabled &= key.as_ref() != "NUMBER";
            if let Some(message) = message {
                self.patterns.insert(key, message);
            } else {
                self.patterns.remove(key.as_ref());
            }
        }
        self.resource_count += 1;
    }

    /// Controls Unicode bidi isolation for both compiled and resolved patterns (on by default).
    pub fn set_use_isolating(&mut self, value: bool) {
        self.use_isolating = value;
        self.bundle.set_use_isolating(value);
        if let Some(bundle) = &mut self.inline_bundle {
            bundle.set_use_isolating(value);
        }
    }

    /// Sets a Fluent placeable formatter. A custom formatter may allocate.
    pub fn set_formatter(&mut self, formatter: Option<Formatter>) {
        self.formatter = formatter;
    }

    /// Registers a host function for this catalog's Fluent patterns.
    pub fn add_function<F>(&mut self, name: &str, function: F) -> Result<(), CatalogError>
    where
        F: for<'a> Fn(&[FluentValue<'a>], &FluentArgs) -> FluentValue<'a> + Send + Sync + 'static,
    {
        let Some(bundle) = &mut self.inline_bundle else {
            return Err(CatalogError::ResolverDisabled);
        };
        let function = Arc::new(function);
        let plain = Arc::clone(&function);
        self.bundle
            .add_function(name, move |args, named| plain(args, named))?;
        bundle.add_function(name, move |args, named| function(args, named))?;
        Ok(())
    }

    fn render_options(&self) -> RenderOptions<'_> {
        RenderOptions {
            rules: &self.rules,
            use_isolating: self.use_isolating,
            number_enabled: self.number_enabled,
            formatter_bundle: self.formatter.map(|_| &self.bundle),
        }
    }

    fn write<'catalog, 'value, Args>(
        &'catalog self,
        key: &str,
        attr: Option<&str>,
        args: &impl Fn() -> Args,
        out: &mut String,
    ) -> Result<(), FormatError<'catalog>>
    where
        Args: Iterator<Item = (&'value str, Argument<'value>)>,
    {
        if let Some(pattern) = self.patterns.get(key).and_then(|msg| msg.pattern(attr)) {
            let _formatter = self
                .formatter
                .map(|formatter| FormatterScope::enter(Some(formatter)));
            return pattern.write(
                &|name: &str| args().find_map(|(key, argument)| (key == name).then_some(argument)),
                out,
                &self.render_options(),
            );
        }

        if self.inline_bundle.is_none() {
            return Err(FormatError::MissingPattern);
        }
        let args = args().map(|(name, argument)| (name, argument.into_fluent()));
        self.write_resolved(&self.bundle, key, attr, args, out)
    }

    fn write_inline<'catalog, 'value, Args>(
        &'catalog self,
        key: &str,
        attr: Option<&str>,
        args: &impl Fn() -> Args,
        parts: &mut Parts<'_>,
    ) -> Result<(), FormatError<'catalog>>
    where
        Args: Iterator<Item = (&'value str, Argument<'value>)>,
    {
        if let Some(pattern) = self.patterns.get(key).and_then(|msg| msg.pattern(attr)) {
            let _formatter = self
                .formatter
                .map(|formatter| FormatterScope::enter(Some(formatter)));
            return pattern.write_inline(
                &|name| args().find_map(|(key, argument)| (key == name).then_some(argument)),
                parts,
                &self.render_options(),
            );
        }
        let bundle = self
            .inline_bundle
            .as_ref()
            .ok_or(FormatError::MissingPattern)?;
        // Give each slot its own backing bytes, with no alias to request arguments.
        let slots: inline_resolver::SlotValues = parts
            .names
            .iter()
            .filter(|name| !name.is_empty())
            .map(|name| Box::from(name.as_str()))
            .collect();
        let args = args()
            .map(|(name, argument)| (name, argument.into_fluent()))
            .chain(
                slots
                    .iter()
                    .map(|slot| (slot.as_ref(), FluentValue::from(slot.as_ref()))),
            );
        self.write_resolved(
            bundle,
            key,
            attr,
            args,
            &mut inline_resolver::Writer::new(parts, &slots),
        )
    }

    fn write_resolved<'catalog, 'value>(
        &'catalog self,
        bundle: &'catalog FluentBundle<FluentResource>,
        key: &str,
        attr: Option<&str>,
        args: impl Iterator<Item = (&'value str, FluentValue<'value>)>,
        out: &mut impl fmt::Write,
    ) -> Result<(), FormatError<'catalog>> {
        let message = bundle.get_message(key).ok_or(FormatError::MissingPattern)?;
        let pattern = match attr {
            Some(name) => message.get_attribute(name).map(|attr| attr.value()),
            None => message.value(),
        }
        .ok_or(FormatError::MissingPattern)?;
        let args = args.collect::<FluentArgs<'_>>();
        let mut errors = Vec::new();
        let _formatter = FormatterScope::enter(self.formatter);
        bundle.write_pattern(out, pattern, Some(&args), &mut errors)?;
        if errors.is_empty() {
            Ok(())
        } else {
            Err(FormatError::Resolve {
                locale: &self.locale,
                errors,
            })
        }
    }
}

struct CompiledMessage {
    value: Option<Pattern>,
    attributes: Vec<(Box<str>, Option<Pattern>)>,
}

impl CompiledMessage {
    fn compile(message: &ast::Message<&str>) -> Self {
        Self {
            value: message.value.as_ref().and_then(Pattern::compile),
            attributes: message
                .attributes
                .iter()
                .map(|attr| (attr.id.name.into(), Pattern::compile(&attr.value)))
                .collect(),
        }
    }

    fn covers(&self, message: &ast::Message<&str>) -> bool {
        (message.value.is_none() || self.value.is_some())
            && self.attributes.iter().all(|(_, pattern)| pattern.is_some())
    }

    fn pattern(&self, attr: Option<&str>) -> Option<&Pattern> {
        match attr {
            Some(attr) => self
                .attributes
                .iter()
                .find(|(name, _)| name.as_ref() == attr)?
                .1
                .as_ref(),
            None => self.value.as_ref(),
        }
    }
}

fn plural_rules(
    locale: &LanguageIdentifier,
    kind: PluralRuleType,
) -> Result<PluralRules, &'static str> {
    let default = "en".parse().map_err(|_| "invalid default locale")?;
    let available = PluralRules::get_locales(kind);
    let matched = negotiate_languages(
        slice::from_ref(locale),
        &available,
        Some(&default),
        NegotiationStrategy::Lookup,
    );
    PluralRules::create(matched.first().copied().unwrap_or(&default).clone(), kind)
}

#[derive(Debug)]
struct CatalogChain {
    primary: FluentCatalog,
    fallbacks: Vec<FluentCatalog>,
}

impl CatalogChain {
    fn iter(&self) -> impl Iterator<Item = &FluentCatalog> {
        iter::once(&self.primary).chain(&self.fallbacks)
    }
}

/// A Fret localizer with a default catalog chain and optional named domains.
pub struct FluentLocalizer {
    default: CatalogChain,
    domains: HashMap<Box<str>, CatalogChain>,
    revision: u64,
    missing_key: Option<Box<MissingKeyHandler>>,
}

impl fmt::Debug for FluentLocalizer {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("FluentLocalizer")
            .field("default", &self.default)
            .field("domains", &self.domains)
            .field("revision", &self.revision)
            .finish_non_exhaustive()
    }
}

impl FluentLocalizer {
    /// Starts at revision zero with the given primary catalog.
    pub fn new(primary: FluentCatalog) -> Self {
        Self {
            default: CatalogChain {
                primary,
                fallbacks: Vec::new(),
            },
            domains: HashMap::new(),
            revision: 0,
            missing_key: None,
        }
    }

    /// Publishes a new primary catalog and advances the revision.
    pub fn set_primary(&mut self, primary: FluentCatalog) {
        self.default.primary = primary;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Publishes fallback catalogs in lookup order and advances the revision.
    pub fn set_fallbacks(&mut self, fallbacks: impl IntoIterator<Item = FluentCatalog>) {
        self.default.fallbacks = fallbacks.into_iter().collect();
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replaces a domain's primary and fallback catalogs and advances the revision.
    pub fn set_domain(
        &mut self,
        domain: impl Into<Box<str>>,
        primary: FluentCatalog,
        fallbacks: impl IntoIterator<Item = FluentCatalog>,
    ) {
        self.domains.insert(
            domain.into(),
            CatalogChain {
                primary,
                fallbacks: fallbacks.into_iter().collect(),
            },
        );
        self.revision = self.revision.wrapping_add(1);
    }

    /// Overrides FTL in the active catalog and advances the revision on success.
    pub fn add_resource_overriding(
        &mut self,
        source: impl Into<String>,
    ) -> Result<(), CatalogError> {
        self.default.primary.add_resource_overriding(source)?;
        self.revision = self.revision.wrapping_add(1);
        Ok(())
    }

    /// Calls `handler(key, attr)` once per request if no catalog has the requested pattern.
    /// Successful fallback lookups and resolution errors do not call the handler.
    pub fn on_missing_key(&mut self, handler: impl Fn(&str, Option<&str>) + Send + Sync + 'static) {
        self.missing_key = Some(Box::new(handler));
    }

    /// Appends the first successful translation. A failed attempt rolls back its output.
    /// If all catalogs fail, returns the first resolution error or [`FormatError::MissingPattern`].
    pub fn try_format<'a>(
        &'a self,
        req: &L10nRequest<'_>,
        out: &mut String,
    ) -> Result<(), FormatError<'a>> {
        self.try_format_message(
            Message {
                key: req.key,
                attr: req.attr,
                domain: req.domain,
                context: req.context,
                plural: req.plural,
            },
            || req.args(),
            out,
        )
    }

    fn try_format_message<'catalog, 'value, Args>(
        &'catalog self,
        message: Message<'value>,
        named: impl Fn() -> Args,
        out: &mut String,
    ) -> Result<(), FormatError<'catalog>>
    where
        Args: Iterator<Item = (&'value str, &'value UiValue)>,
    {
        let start = out.len();
        let mut failure = FormatError::MissingPattern;
        let args = || Argument::request_args(message.context, message.plural, named());
        let chain = match message.domain {
            Some(domain) => Some(self.domains.get(domain).unwrap_or(&self.default)),
            None => Some(&self.default),
        };
        for catalog in chain.into_iter().flat_map(CatalogChain::iter) {
            match catalog.write(message.key, message.attr, &args, out) {
                Ok(()) => return Ok(()),
                Err(error) => {
                    out.truncate(start);
                    if matches!(failure, FormatError::MissingPattern) {
                        failure = error;
                    }
                }
            }
        }
        if matches!(failure, FormatError::MissingPattern)
            && let Some(handler) = &self.missing_key
        {
            handler(message.key, message.attr);
        }
        Err(failure)
    }

    fn format_inline_message<'value, Args>(
        &self,
        message: Message<'value>,
        named: impl Fn() -> Args,
        names: &[SmolStr],
        out: &mut Vec<LocalizedPart>,
    ) -> bool
    where
        Args: Iterator<Item = (&'value str, &'value UiValue)>,
    {
        INLINE_TEXT.with(|cache| {
            let mut text = cache.take();
            let start = out.len();
            let chain = message
                .domain
                .and_then(|domain| self.domains.get(domain))
                .unwrap_or(&self.default);
            let args = || Argument::request_args(message.context, message.plural, named());
            let mut parts = Parts {
                names,
                out,
                text: &mut text,
            };
            for catalog in chain.iter() {
                parts.text.clear();
                if catalog
                    .write_inline(message.key, message.attr, &args, &mut parts)
                    .is_ok()
                {
                    parts.flush();
                    cache.set(text);
                    return true;
                }
                parts.out.truncate(start);
            }
            cache.set(text);
            false
        })
    }
}

impl Localizer for FluentLocalizer {
    fn revision(&self) -> u64 {
        self.revision
    }

    fn locale(&self) -> &str {
        &self.default.primary.locale
    }

    fn direction(&self) -> Direction {
        self.default.primary.direction
    }

    fn format(&self, req: &L10nRequest<'_>, out: &mut String) -> bool {
        self.try_format(req, out).is_ok()
    }

    fn format_inline(
        &self,
        req: &L10nRequest<'_>,
        names: &[SmolStr],
        out: &mut Vec<LocalizedPart>,
    ) -> bool {
        self.format_inline_message(
            Message {
                key: req.key,
                attr: req.attr,
                domain: req.domain,
                context: req.context,
                plural: req.plural,
            },
            || req.args(),
            names,
            out,
        )
    }
}

#[cfg(test)]
mod tests;
