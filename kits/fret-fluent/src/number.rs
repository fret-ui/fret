use std::{borrow::Cow, fmt, io::Write as _};

use fluent_bundle::{
    FluentArgs, FluentValue,
    builtins::NUMBER,
    types::{FluentNumber, FluentNumberOptions, FluentNumberType, FluentType},
};
use fret_data::MAX_EXACT_INTEGER;
use intl_memoizer::{IntlLangMemoizer, concurrent};
use intl_pluralrules::{PluralCategory, PluralRules, operands::PluralOperands};

pub(crate) mod resolver;

pub(crate) const MAX_FRACTION_DIGITS: usize = 20;

fn bounded_fraction_digits(digits: Option<usize>) -> Option<usize> {
    digits.map(|digits| digits.min(MAX_FRACTION_DIGITS))
}

pub(crate) fn bound_fraction_options(options: &mut FluentNumberOptions) {
    options.minimum_fraction_digits = bounded_fraction_digits(options.minimum_fraction_digits);
    options.maximum_fraction_digits = bounded_fraction_digits(options.maximum_fraction_digits);
}

fn fraction_digits(options: &FluentNumberOptions) -> (usize, Option<usize>) {
    let maximum = bounded_fraction_digits(options.maximum_fraction_digits);
    let minimum = bounded_fraction_digits(options.minimum_fraction_digits)
        .unwrap_or(0)
        .min(maximum.unwrap_or(MAX_FRACTION_DIGITS));
    (minimum, maximum)
}

/// An integer argument too wide for Fluent's `f64` number representation.
///
/// Custom formatters and host functions can downcast the payload of
/// [`FluentValue::Custom`] to this type using `as_any().downcast_ref()`.
#[derive(Clone, Debug, PartialEq)]
pub struct FluentInteger {
    pub(crate) value: i64,
    pub(crate) options: FluentNumberOptions,
}

impl FluentInteger {
    /// Pairs an exact signed integer with its formatting options.
    pub const fn new(value: i64, options: FluentNumberOptions) -> Self {
        Self { value, options }
    }

    /// Exact signed value before any formatting or rounding.
    pub const fn value(&self) -> i64 {
        self.value
    }

    /// Formatting options applied by Fluent's `NUMBER` function.
    pub const fn options(&self) -> &FluentNumberOptions {
        &self.options
    }
}

impl FluentType for FluentInteger {
    fn duplicate(&self) -> Box<dyn FluentType + Send> {
        Box::new(self.clone())
    }

    fn as_string(&self, _: &IntlLangMemoizer) -> Cow<'static, str> {
        self.format().into()
    }

    fn as_string_threadsafe(&self, _: &concurrent::IntlLangMemoizer) -> Cow<'static, str> {
        self.format().into()
    }
}

impl FluentInteger {
    fn format(&self) -> String {
        Number::Integer(self.value).format(&self.options)
    }
}

/// An unsigned integer argument too wide for Fluent's `f64` number representation.
///
/// Custom formatters and host functions can downcast the payload of
/// [`FluentValue::Custom`] to this type using `as_any().downcast_ref()`.
#[derive(Clone, Debug, PartialEq)]
pub struct FluentUnsignedInteger {
    pub(crate) value: u64,
    pub(crate) options: FluentNumberOptions,
}

impl FluentUnsignedInteger {
    /// Pairs an exact unsigned integer with its formatting options.
    pub const fn new(value: u64, options: FluentNumberOptions) -> Self {
        Self { value, options }
    }

    /// Exact unsigned value before any formatting or rounding.
    pub const fn value(&self) -> u64 {
        self.value
    }

    /// Formatting options applied by Fluent's `NUMBER` function.
    pub const fn options(&self) -> &FluentNumberOptions {
        &self.options
    }
}

impl FluentType for FluentUnsignedInteger {
    fn duplicate(&self) -> Box<dyn FluentType + Send> {
        Box::new(self.clone())
    }

    fn as_string(&self, _: &IntlLangMemoizer) -> Cow<'static, str> {
        self.format().into()
    }

    fn as_string_threadsafe(&self, _: &concurrent::IntlLangMemoizer) -> Cow<'static, str> {
        self.format().into()
    }
}

impl FluentUnsignedInteger {
    fn format(&self) -> String {
        Number::Unsigned(self.value).format(&self.options)
    }
}

pub(crate) fn number_function<'a>(
    positional: &[FluentValue<'a>],
    named: &FluentArgs,
) -> FluentValue<'a> {
    if let Some(FluentValue::Custom(value)) = positional.first() {
        if let Some(integer) = value.as_ref().as_any().downcast_ref::<FluentInteger>() {
            let mut integer = integer.clone();
            integer.options.merge(named);
            bound_fraction_options(&mut integer.options);
            return FluentValue::Custom(Box::new(integer));
        }
        if let Some(integer) = value
            .as_ref()
            .as_any()
            .downcast_ref::<FluentUnsignedInteger>()
        {
            let mut integer = integer.clone();
            integer.options.merge(named);
            bound_fraction_options(&mut integer.options);
            return FluentValue::Custom(Box::new(integer));
        }
    }
    let mut number = NUMBER(positional, named);
    if let FluentValue::Number(number) = &mut number {
        bound_fraction_options(&mut number.options);
    }
    number
}

#[derive(Clone, Copy)]
pub(crate) enum Number {
    Integer(i64),
    Unsigned(u64),
    Float(f64),
}

impl Number {
    fn is_wide_integer(self) -> bool {
        match self {
            Self::Integer(value) => value.unsigned_abs() > MAX_EXACT_INTEGER,
            Self::Unsigned(value) => value > MAX_EXACT_INTEGER,
            Self::Float(_) => false,
        }
    }

    pub(crate) fn format(self, options: &FluentNumberOptions) -> String {
        let mut out = String::new();
        self.write(&mut out, options)
            .expect("the decimal buffer holds any f64");
        out
    }

    pub(crate) fn into_fluent(self, mut options: FluentNumberOptions) -> FluentValue<'static> {
        bound_fraction_options(&mut options);
        let wide = self.is_wide_integer();
        match self {
            Self::Integer(value) if wide => {
                FluentValue::Custom(Box::new(FluentInteger { value, options }))
            }
            Self::Integer(value) => FluentNumber::new(value as f64, options).into(),
            Self::Unsigned(value) if wide => {
                FluentValue::Custom(Box::new(FluentUnsignedInteger { value, options }))
            }
            Self::Unsigned(value) => FluentNumber::new(value as f64, options).into(),
            Self::Float(value) => FluentNumber::new(value, options).into(),
        }
    }

    pub(crate) fn write(
        self,
        out: &mut impl fmt::Write,
        options: &FluentNumberOptions,
    ) -> fmt::Result {
        let (minimum, maximum) = fraction_digits(options);
        let fraction = match self {
            Self::Integer(number) => {
                write!(out, "{number}")?;
                None
            }
            Self::Unsigned(number) => {
                write!(out, "{number}")?;
                None
            }
            Self::Float(number) if !number.is_finite() || (minimum == 0 && maximum.is_none()) => {
                return write!(out, "{number}");
            }
            Self::Float(number) => {
                let mut buffer = DecimalBuffer::default();
                let decimal = buffer.rounded(number, maximum)?;
                out.write_str(decimal)?;
                decimal.split_once('.').map(|(_, fraction)| fraction.len())
            }
        };
        let padding = minimum.saturating_sub(fraction.unwrap_or(0));
        if padding > 0 && fraction.is_none() {
            out.write_char('.')?;
        }
        const ZEROS: &str = "00000000000000000000";
        out.write_str(&ZEROS[..padding])
    }

    pub(crate) fn matches(self, key: Self) -> bool {
        match (self, key) {
            (Self::Integer(left), Self::Integer(right)) => left == right,
            (Self::Unsigned(left), Self::Unsigned(right)) => left == right,
            (Self::Integer(left), Self::Unsigned(right))
            | (Self::Unsigned(right), Self::Integer(left)) => {
                u64::try_from(left).is_ok_and(|left| left == right)
            }
            (Self::Float(left), Self::Float(right)) => left == right,
            (Self::Integer(integer), Self::Float(float))
            | (Self::Float(float), Self::Integer(integer)) => {
                (i64::MIN as f64..-(i64::MIN as f64)).contains(&float)
                    && float.fract() == 0.0
                    && float as i64 == integer
            }
            (Self::Unsigned(integer), Self::Float(float))
            | (Self::Float(float), Self::Unsigned(integer)) => {
                (0.0..U64_LIMIT).contains(&float) && float.fract() == 0.0 && float as u64 == integer
            }
        }
    }

    pub(crate) fn select(
        self,
        rules: &PluralRules,
        options: &FluentNumberOptions,
    ) -> Option<PluralCategory> {
        let (minimum, maximum) = fraction_digits(options);
        let mut operands = match self {
            Self::Integer(number) => PluralOperands::from(number.unsigned_abs()),
            Self::Unsigned(number) => PluralOperands::from(number),
            Self::Float(number) if !number.is_finite() => return None,
            Self::Float(number) if number.fract() == 0.0 => {
                let absolute = number.abs();
                let integer = if absolute < U64_LIMIT {
                    absolute as u64
                } else {
                    CLDR_PERIOD + (absolute % CLDR_PERIOD as f64) as u64
                };
                PluralOperands {
                    n: absolute,
                    ..PluralOperands::from(integer)
                }
            }
            Self::Float(number) => {
                let mut buffer = DecimalBuffer::default();
                PluralOperands::try_from(buffer.rounded(number, maximum).ok()?).ok()?
            }
        };
        if minimum > operands.v {
            let padded = u128::from(operands.f) * 10_u128.pow((minimum - operands.v) as u32);
            operands.f = u64::try_from(padded)
                .unwrap_or_else(|_| CLDR_PERIOD + (padded % u128::from(CLDR_PERIOD)) as u64);
            operands.v = minimum;
        }
        rules.select(operands).ok()
    }
}

pub(crate) struct NumericLiteral {
    pub(crate) number: Number,
    pub(crate) options: FluentNumberOptions,
}

impl NumericLiteral {
    pub(crate) fn matches(&self, number: Number, options: &FluentNumberOptions) -> bool {
        self.options == *options && self.number.matches(number)
    }

    pub(crate) fn parse(value: &str) -> Option<Self> {
        if let Ok(integer) = value.parse::<i64>()
            && (integer != 0 || !value.starts_with('-'))
        {
            return Some(Self {
                number: Number::Integer(integer),
                options: FluentNumberOptions::default(),
            });
        }
        if !value.starts_with('-')
            && let Ok(unsigned) = value.parse::<u64>()
        {
            return Some(Self {
                number: Number::Unsigned(unsigned),
                options: FluentNumberOptions::default(),
            });
        }
        let float: FluentNumber = value.parse().ok()?;
        Some(Self {
            number: Number::Float(float.value),
            options: float.options,
        })
    }
}

const U64_LIMIT: f64 = u64::MAX as f64;

/// CLDR 37's generated rules compare `i` and `f` with small constants or take
/// their residues modulo divisors of one million. When an operand cannot fit,
/// keep it beyond every literal range and preserve all of those residues.
const CLDR_PERIOD: u64 = 1_000_000;

const DISPLAY_CAPACITY: usize = 384;

struct DecimalBuffer([u8; DISPLAY_CAPACITY]);

impl Default for DecimalBuffer {
    fn default() -> Self {
        Self([0; DISPLAY_CAPACITY])
    }
}

impl DecimalBuffer {
    fn format(&mut self, number: f64) -> Result<&str, fmt::Error> {
        let mut remaining = self.0.as_mut_slice();
        write!(&mut remaining, "{number}").map_err(|_| fmt::Error)?;
        let len = DISPLAY_CAPACITY - remaining.len();
        str::from_utf8(&self.0[..len]).map_err(|_| fmt::Error)
    }

    fn rounded(&mut self, number: f64, maximum: Option<usize>) -> Result<&str, fmt::Error> {
        let decimal = self.format(number)?;
        let len = decimal.len();
        let Some((whole, fraction)) = decimal.split_once('.') else {
            return str::from_utf8(&self.0[..len]).map_err(|_| fmt::Error);
        };
        let Some(digits) = maximum.filter(|&digits| digits < fraction.len()) else {
            return str::from_utf8(&self.0[..len]).map_err(|_| fmt::Error);
        };
        let point = whole.len();
        let round_up = self.0[point + 1 + digits] >= b'5';
        let mut end = if digits == 0 {
            point
        } else {
            point + 1 + digits
        };
        if round_up {
            let sign = usize::from(self.0[0] == b'-');
            if !round_decimal_up(&mut self.0[sign..end]) {
                self.0.copy_within(sign..end, sign + 1);
                self.0[sign] = b'1';
                end += 1;
            }
        }
        if digits > 0 {
            while self.0[end - 1] == b'0' {
                end -= 1;
            }
            if self.0[end - 1] == b'.' {
                end -= 1;
            }
        }
        str::from_utf8(&self.0[..end]).map_err(|_| fmt::Error)
    }
}

fn round_decimal_up(digits: &mut [u8]) -> bool {
    for digit in digits.iter_mut().rev() {
        match *digit {
            b'.' => {}
            b'9' => *digit = b'0',
            _ => {
                *digit += 1;
                return true;
            }
        }
    }
    false
}

#[derive(Clone)]
pub(crate) struct NumberRules {
    pub(crate) cardinal: PluralRules,
    pub(crate) ordinal: PluralRules,
}

pub(crate) fn plural_keyword(name: &str) -> Option<PluralCategory> {
    use PluralCategory::*;
    match name {
        "zero" => Some(ZERO),
        "one" => Some(ONE),
        "two" => Some(TWO),
        "few" => Some(FEW),
        "many" => Some(MANY),
        "other" => Some(OTHER),
        _ => None,
    }
}

impl NumberRules {
    pub(crate) fn for_type(&self, kind: FluentNumberType) -> &PluralRules {
        match kind {
            FluentNumberType::Cardinal => &self.cardinal,
            FluentNumberType::Ordinal => &self.ordinal,
        }
    }
}
