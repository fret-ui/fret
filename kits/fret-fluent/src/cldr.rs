//! Compact, static CLDR formatting patterns for the locales enabled at build time.

mod calendar;
mod data;

pub use calendar::CalendarData;
pub use intl_pluralrules::PluralCategory;

/// Symbols and grouping rules for the locale's default numbering system.
#[derive(Debug)]
pub struct NumberSymbols {
    decimal: &'static str,
    group: &'static str,
    plus: &'static str,
    minus: &'static str,
    digits: &'static str,
    minimum_grouping_digits: u8,
}

impl NumberSymbols {
    /// Defines the symbols, digits and grouping threshold for a locale.
    pub const fn new(
        decimal: &'static str,
        group: &'static str,
        plus: &'static str,
        minus: &'static str,
        digits: &'static str,
        minimum_grouping_digits: u8,
    ) -> Self {
        Self {
            decimal,
            group,
            plus,
            minus,
            digits,
            minimum_grouping_digits,
        }
    }

    /// Separator between the integer and fractional parts.
    pub const fn decimal(&self) -> &'static str {
        self.decimal
    }

    /// Separator between groups of integer digits.
    pub const fn group(&self) -> &'static str {
        self.group
    }

    /// Positive sign, including any directional marks.
    pub const fn plus(&self) -> &'static str {
        self.plus
    }

    /// Negative sign, including any directional marks.
    pub const fn minus(&self) -> &'static str {
        self.minus
    }

    /// The digits zero through nine in the locale's default numbering system.
    pub const fn digits(&self) -> &'static str {
        self.digits
    }

    /// Minimum digits before the first separator needed to enable grouping.
    pub const fn minimum_grouping_digits(&self) -> u8 {
        self.minimum_grouping_digits
    }
}

/// CLDR two-element and multi-element list patterns with `{0}` and `{1}` placeholders.
#[derive(Debug)]
pub struct ListPatterns {
    pair: &'static str,
    start: &'static str,
    middle: &'static str,
    end: &'static str,
}

impl ListPatterns {
    /// Sets the pair, opening, intermediate and final list patterns.
    pub const fn new(
        pair: &'static str,
        start: &'static str,
        middle: &'static str,
        end: &'static str,
    ) -> Self {
        Self {
            pair,
            start,
            middle,
            end,
        }
    }

    /// Joins exactly two items.
    pub const fn pair(&self) -> &'static str {
        self.pair
    }

    /// Joins the first two items of a longer list.
    pub const fn start(&self) -> &'static str {
        self.start
    }

    /// Appends an intermediate item to the list built so far.
    pub const fn middle(&self) -> &'static str {
        self.middle
    }

    /// Appends the final item of a longer list.
    pub const fn end(&self) -> &'static str {
        self.end
    }
}

/// CLDR patterns with `other` as the default for missing plural categories.
#[derive(Debug)]
pub struct PluralPatterns(&'static str);

impl PluralPatterns {
    /// Returns the category's pattern, falling back to `other` when absent.
    pub fn get(&self, category: PluralCategory) -> &'static str {
        let index: usize = match category {
            PluralCategory::OTHER => 0,
            PluralCategory::ZERO => 1,
            PluralCategory::ONE => 2,
            PluralCategory::TWO => 3,
            PluralCategory::FEW => 4,
            PluralCategory::MANY => 5,
        };
        let mut patterns = self.0.split('\n');
        let other = patterns.next().unwrap_or_default();
        index
            .checked_sub(1)
            .and_then(|index| patterns.nth(index))
            .filter(|pattern| !pattern.is_empty())
            .unwrap_or(other)
    }
}

/// Unit in which a relative time offset is expressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeTimeUnit {
    /// Offset in seconds.
    Second,
    /// Offset in minutes.
    Minute,
    /// Offset in hours.
    Hour,
    /// Offset in days.
    Day,
    /// Offset in weeks.
    Week,
    /// Offset in months.
    Month,
    /// Offset in three-month periods.
    Quarter,
    /// Offset in years.
    Year,
}

/// Named offsets and numeric patterns for one relative time unit.
#[derive(Debug)]
pub struct RelativeTimePatterns {
    names: &'static [(i8, &'static str)],
    /// Patterns for amounts before the reference time.
    pub past: PluralPatterns,
    /// Patterns for amounts after the reference time.
    pub future: PluralPatterns,
}

impl RelativeTimePatterns {
    /// Returns a named relative value such as `yesterday` when CLDR supplies one.
    pub fn named(&self, offset: i8) -> Option<&'static str> {
        self.names
            .iter()
            .find_map(|&(key, name)| (key == offset).then_some(name))
    }
}

/// Formatting data for one of the locales compiled into the crate.
#[derive(Debug)]
pub struct LocaleData {
    /// Language and region of the selected CLDR data.
    pub locale: &'static str,
    /// Digits, separators and signs for numeric output.
    pub numbers: NumberSymbols,
    /// Standard decimal pattern, including grouping and fraction positions.
    pub decimal_pattern: &'static str,
    /// Three-letter currency code for the locale's territory.
    pub default_currency: &'static str,
    /// Standard CLDR currency pattern. `¤` marks the currency symbol.
    pub currency_pattern: &'static str,
    /// Currency pattern for an alphabetic symbol adjacent to the number.
    pub currency_pattern_alpha_next_to_number: &'static str,
    /// Patterns for conjunctions such as “A, B, and C”.
    pub and_list: ListPatterns,
    /// Patterns for alternatives such as “A, B, or C”.
    pub or_list: ListPatterns,
    /// Short decimal patterns indexed by base-10 exponent starting at 3.
    pub compact_patterns: &'static [PluralPatterns],
    currencies: &'static str,
    relative: &'static [RelativeTimePatterns; 8],
}

impl LocaleData {
    /// Resolves the case-insensitive primary language, falling back to `en-US`.
    pub fn for_locale(locale: &str) -> &'static Self {
        let language = calendar::language(locale);
        data::LOCALES
            .iter()
            .find(|data| calendar::language(data.locale).eq_ignore_ascii_case(language))
            .unwrap_or(&data::LOCALES[0])
    }

    /// Returns the distinct CLDR symbol for an uppercase currency code.
    /// Use the currency code itself if this returns `None`.
    pub fn currency_symbol(&self, code: &str) -> Option<&'static str> {
        if code.len() != 3 || !code.bytes().all(|byte| byte.is_ascii_uppercase()) {
            return None;
        }
        self.currencies
            .lines()
            .find_map(|entry| entry.strip_prefix(code))
    }

    /// Selects a raw CLDR short decimal pattern by absolute magnitude and plural category.
    /// `0` denotes ordinary decimal formatting. Above the last bucket, use that bucket's scale.
    pub fn compact_pattern(
        &self,
        magnitude: u64,
        category: PluralCategory,
    ) -> Option<&'static str> {
        let index = magnitude.checked_ilog10()?.checked_sub(3)? as usize;
        self.compact_patterns
            .get(index)
            .or_else(|| self.compact_patterns.last())
            .map(|patterns| patterns.get(category))
    }

    /// Returns the named and pluralized relative time patterns for `unit`.
    pub fn relative_time(&self, unit: RelativeTimeUnit) -> &RelativeTimePatterns {
        &self.relative[unit as usize]
    }

    /// Returns the Gregorian calendar labels for this locale.
    pub fn calendar(&self) -> &'static CalendarData {
        CalendarData::for_locale(self.locale)
    }
}
