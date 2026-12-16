//! Explicit, host-selected decimal syntax. No ambient locale or global state.
use smol_str::SmolStr;
use std::borrow::Cow;

/// State of a localized decimal literal while editing.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum NumberParseStatus {
    /// No input yet.
    #[default]
    Empty,
    /// A sign, decimal point or exponent still needs digits.
    Partial,
    /// Finite value in the requested interval.
    Valid(f64),
    /// Malformed digits, separators or grouping.
    Invalid,
    /// Overflow or a value outside the requested interval.
    OutOfRange,
}

/// Decimal mark, optional three-digit grouping and contiguous decimal digit set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NumberSyntax {
    decimal: char,
    group: Option<char>,
    zero: char,
}
impl Default for NumberSyntax {
    fn default() -> Self {
        Self::ASCII
    }
}
impl NumberSyntax {
    /// Rust-style ungrouped decimal input.
    pub const ASCII: Self = Self {
        decimal: '.',
        group: None,
        zero: '0',
    };
    /// English (United States).
    pub const EN_US: Self = Self {
        group: Some(','),
        ..Self::ASCII
    };
    /// German (Germany).
    pub const DE_DE: Self = Self {
        decimal: ',',
        group: Some('.'),
        zero: '0',
    };
    /// French (France), with narrow no-break spaces.
    pub const FR_FR: Self = Self {
        group: Some(' '),
        ..Self::DE_DE
    };
    /// Arabic (Egypt), accepting Arabic-Indic and ASCII digits.
    pub const AR_EG: Self = Self {
        decimal: '٫',
        group: Some('٬'),
        zero: '٠',
    };

    /// Defines a syntax without ambiguous separators or operator characters.
    pub fn new(decimal: char, group: Option<char>, zero: char) -> Option<Self> {
        let syntax = Self {
            decimal,
            group,
            zero,
        };
        if group == Some(decimal)
            || decimal.is_whitespace()
            || !(0..10).all(|i| char::from_u32(zero as u32 + i).is_some_and(char::is_numeric))
            || zero.is_ascii_digit() && zero != '0'
            || [Some(decimal), group]
                .into_iter()
                .flatten()
                .any(|ch| syntax.digit(ch).is_some() || "+-*/=()eE".contains(ch))
        {
            return None;
        }
        Some(syntax)
    }
    fn digit(self, c: char) -> Option<char> {
        if c.is_ascii_digit() {
            return Some(c);
        }
        char::from_digit((c as u32).checked_sub(self.zero as u32)?, 10)
    }
    // Normalize only the literal. Arithmetic operators, constants and unit names
    // remain in the original input, even if a unit contains punctuation.
    pub(super) fn literal(self, input: &str) -> Option<(Cow<'_, str>, usize)> {
        if self == Self::ASCII {
            let n = input
                .bytes()
                .take_while(|c| c.is_ascii_digit() || *c == b'.')
                .count();
            return Some((Cow::Borrowed(&input[..n]), n));
        }
        let mut result = String::new();
        let mut end = 0;
        let mut grouped = false;
        let mut digits = 0;
        let mut fraction = false;
        for (i, c) in input.char_indices() {
            if let Some(d) = self.digit(c) {
                result.push(d);
                digits += 1;
            } else if c == self.decimal && !fraction {
                if grouped && digits != 3 {
                    return None;
                }
                fraction = true;
                result.push('.');
            } else if self.group == Some(c) {
                if fraction || digits == 0 || digits > 3 || grouped && digits != 3 {
                    return None;
                }
                grouped = true;
                digits = 0;
            } else {
                break;
            }
            end = i + c.len_utf8();
        }
        if grouped && !fraction && digits != 3 {
            return None;
        }
        Some((Cow::Owned(result), end))
    }
    pub(super) fn partial(self, text: &str) -> bool {
        let text = text.trim();
        if matches!(text, "-" | "+") {
            return true;
        }
        let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
        let stem = if let Some(integer) = unsigned.strip_suffix(self.decimal) {
            if integer.is_empty() {
                return true;
            }
            if integer.contains(self.decimal) {
                return false;
            }
            integer
        } else {
            let exp = unsigned.strip_suffix(['+', '-']).unwrap_or(unsigned);
            let Some(mantissa) = exp.strip_suffix(['e', 'E']) else {
                return false;
            };
            mantissa
        };
        self.literal(stem).is_some_and(|(literal, n)| {
            n == stem.len() && literal.bytes().any(|b| b.is_ascii_digit())
        })
    }
    /// Classifies a single signed literal including an optional exponent.
    pub fn parse(self, text: &str, min: f64, max: f64) -> NumberParseStatus {
        use NumberParseStatus::*;
        let text = text.trim();
        if text.is_empty() {
            return Empty;
        }
        if self.partial(text) {
            return Partial;
        }
        let (sign, text) = if let Some(s) = text.strip_prefix('-') {
            (-1.0, s)
        } else {
            (1.0, text.strip_prefix('+').unwrap_or(text))
        };
        let Some((value, n)) = self.decimal_value(text) else {
            return Invalid;
        };
        let value = value * sign;
        if n != text.len() {
            Invalid
        } else if !value.is_finite() || !(min..=max).contains(&value) {
            OutOfRange
        } else {
            Valid(value)
        }
    }
    pub(super) fn decimal_value(self, text: &str) -> Option<(f64, usize)> {
        let (mut literal, mut end) = self.literal(text)?;
        let bytes = text.as_bytes();
        if matches!(bytes.get(end), Some(b'e' | b'E')) {
            let mut at = end + 1;
            at += usize::from(matches!(bytes.get(at), Some(b'+' | b'-')));
            let digits = text[at..]
                .chars()
                .take_while(|c| self.digit(*c).is_some())
                .map(char::len_utf8)
                .sum::<usize>();
            if digits > 0 {
                if self == Self::ASCII {
                    literal = Cow::Borrowed(&text[..at + digits]);
                } else {
                    literal.to_mut().push_str(&text[end..at]);
                    literal
                        .to_mut()
                        .extend(text[at..at + digits].chars().filter_map(|c| self.digit(c)));
                }
                end = at + digits;
            }
        }
        Some((literal.parse().ok()?, end))
    }
}

/// Host formatting preferences. Authored precision and units stay on the control.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NumberFormatOptions {
    syntax: NumberSyntax,
    grouping: bool,
}
impl NumberFormatOptions {
    /// Selects the parser and formatter for this control.
    pub fn new(syntax: NumberSyntax) -> Self {
        Self {
            syntax,
            grouping: false,
        }
    }
    /// Enables grouping on output when the syntax defines a separator.
    pub fn with_grouping(mut self, enabled: bool) -> Self {
        self.grouping = enabled;
        self
    }
    /// Input syntax used by this format.
    pub fn syntax(self) -> NumberSyntax {
        self.syntax
    }
    pub(super) fn localize(self, text: SmolStr) -> SmolStr {
        let Self {
            syntax:
                NumberSyntax {
                    decimal,
                    group,
                    zero,
                },
            grouping,
        } = self;
        if self.syntax == NumberSyntax::ASCII {
            return text;
        }
        let integer = text.find('.').unwrap_or(text.len());
        let mut out = String::new();
        for (i, c) in text.char_indices() {
            if c.is_ascii_digit() {
                if grouping
                    && i > usize::from(text.starts_with('-'))
                    && i < integer
                    && (integer - i).is_multiple_of(3)
                    && let Some(sep) = group
                {
                    out.push(sep);
                }
                out.push(char::from_u32(zero as u32 + c as u32 - '0' as u32).unwrap_or(c));
            } else {
                out.push(if c == '.' { decimal } else { c });
            }
        }
        out.into()
    }
}
