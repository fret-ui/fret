//! Host-supplied store reads, constants, and text bindings.

use std::{
    fmt::{self, Write},
    slice,
    sync::Arc,
};

use smallvec::{SmallVec, smallvec};
use smol_str::SmolStr;

use crate::{
    i18n::{L10nRequest, Localizer},
    value::{PathId, UiValue, ValueKind, ValueSlots},
};

mod catalog;
mod lengths;
mod path;

pub use catalog::{CatalogSignature, ExprType, LocalizationProfile};
pub(crate) use lengths::{valid_calc_length, valid_track_text};
pub use path::{PathAccess, PathAccessError, VectorChannel, resolve_path_access};

pub(crate) fn value_kind(value: &UiValue) -> ValueKind {
    if fret_core::layout::CalcLengths::has_expression_tag(value) {
        ValueKind::Length
    } else {
        value.into()
    }
}

/// A host-supplied expression with resolved store paths.
#[derive(Debug, Clone, PartialEq)]
pub enum CompiledExpr {
    /// Reads a single interned path.
    Direct(PathId),
    /// Formats interpolated text.
    Format(ExprCode),
    /// A constant or a resolved vector component read.
    StackOps(ExprCode),
    /// Looks up a localized message.
    Localize {
        /// Message identifier in the catalog.
        key: SmolStr,
        /// Optional message attribute.
        attr: Option<SmolStr>,
        /// Localization options.
        args: Box<LocalizeArgs>,
        /// Fallback content if localization cannot resolve the message.
        fallback: Option<SmolStr>,
    },
}

/// Buffers retained across evaluations by the data store.
#[derive(Debug, Default)]
pub struct EvalScratch {
    text: String,
    localized: String,
}

/// Options for a host-supplied literal localization call.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LocalizeArgs {
    _private: (),
}

/// Static metadata for a translation lookup in a host expression.
#[derive(Debug, Clone, Copy)]
pub struct LocalizationCall<'a> {
    pub(crate) key: &'a str,
    pub(crate) attr: Option<&'a str>,
    pub(crate) domain: Option<&'a str>,
    pub(crate) names: &'a [SmolStr],
    pub(crate) has_context: bool,
    pub(crate) has_plural: bool,
    pub(crate) inline_count: usize,
    pub(crate) range: Option<(u32, u32)>,
}

impl<'a> LocalizationCall<'a> {
    /// Describes a message lookup with named arguments and no context or plural count.
    pub const fn new(key: &'a str, names: &'a [SmolStr]) -> Self {
        Self {
            key,
            attr: None,
            domain: None,
            names,
            has_context: false,
            has_plural: false,
            inline_count: 0,
            range: None,
        }
    }

    crate::macros::accessors! {
        /// Message identifier in the catalog.
        pub [const] fn key(&self) -> &'a str = self.key;
        /// Optional message attribute.
        pub [const] fn attr(&self) -> Option<&'a str> = self.attr;
        /// Explicit catalog domain, when present.
        pub [const] fn domain(&self) -> Option<&'a str> = self.domain;
        /// Argument names in the authored order.
        pub [const] fn names(&self) -> &'a [SmolStr] = self.names;
        /// Whether the call supplies a grammatical context.
        pub [const] fn has_context(&self) -> bool = self.has_context;
        /// Whether the call supplies a plural count.
        pub [const] fn has_plural(&self) -> bool = self.has_plural;
        /// Number of declared inline placeholders.
        pub [const] fn inline_count(&self) -> usize = self.inline_count;
        /// Absolute UTF-8 byte offsets (start, exclusive end) for a call.
        pub [const] fn range(&self) -> Option<(u32, u32)> = self.range;
    }

    crate::macros::refinements! {
        [const] fn with_domain(domain: Option<&'a str>);
        [const] fn with_attr(attr: Option<&'a str>);
        [const] fn with_has_plural(has_plural: bool);
        [const] fn with_has_context(has_context: bool);
        [const] fn with_inline_count(inline_count: usize);
        [const] fn with_range(range: Option<(u32, u32)>);
    }
}

pub(crate) enum FormatOperand<'a> {
    Path(PathId),
    Literal(&'a UiValue),
}

/// Resolved operands and their static store dependencies.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ExprCode {
    operands: Arc<[CompiledExpr]>,
    deps: SmallVec<[PathId; 4]>,
    channel: Option<VectorChannel>,
    literal: Option<UiValue>,
}

impl CompiledExpr {
    /// Creates an expression with a constant value and no dependencies.
    pub fn literal(value: UiValue) -> Self {
        Self::StackOps(ExprCode {
            literal: Some(value),
            ..Default::default()
        })
    }

    /// Formats consecutive segments and tracks the combined dependencies.
    pub fn interpolate(segments: impl IntoIterator<Item = Self>) -> Self {
        let operands: Arc<[_]> = segments.into_iter().collect();
        let mut deps = SmallVec::new();
        for path in operands.iter().flat_map(Self::dependencies) {
            if !deps.contains(&path) {
                deps.push(path);
            }
        }
        Self::Format(ExprCode {
            operands,
            deps,
            ..Default::default()
        })
    }

    pub(crate) fn direct_path(&self) -> Option<PathId> {
        match self {
            Self::Direct(path) => Some(*path),
            _ => None,
        }
    }

    pub(crate) fn visit_simple_format(
        &self,
        mut visit: impl FnMut(FormatOperand<'_>),
    ) -> Option<()> {
        let Self::Format(code) = self else {
            return None;
        };
        if let Some(value) = &code.literal {
            visit(FormatOperand::Literal(value));
        }
        if code.channel.is_some() {
            return None;
        }
        for expr in code.operands.iter() {
            let operand = match expr {
                Self::Direct(path) => FormatOperand::Path(*path),
                Self::StackOps(code) => FormatOperand::Literal(code.literal.as_ref()?),
                _ => return None,
            };
            visit(operand);
        }
        Some(())
    }

    /// Lists each static path once, including the locale revision for translations.
    pub fn dependencies(&self) -> impl Iterator<Item = PathId> + '_ {
        let paths = match self {
            Self::Direct(path) => slice::from_ref(path),
            Self::StackOps(code) | Self::Format(code) => code.deps.as_slice(),
            Self::Localize { .. } => &[PathId::LOCALE_REV],
        };
        paths.iter().copied()
    }

    /// Creates an expression for an already-resolved path.
    pub fn from_path_access(access: PathAccess<PathId>) -> Self {
        if let Some(channel) = access.channel {
            Self::StackOps(ExprCode {
                operands: Arc::default(),
                deps: smallvec![access.base],
                channel: Some(channel),
                literal: None,
            })
        } else {
            Self::Direct(access.base)
        }
    }

    /// Returns the access encoded by a single path or resolved vector component.
    pub fn path_access(&self) -> Option<PathAccess<PathId>> {
        match self {
            Self::Direct(base) => Some(PathAccess::whole(*base)),
            Self::StackOps(code) => Some(PathAccess {
                base: *code.deps.first()?,
                channel: Some(code.channel?),
            }),
            _ => None,
        }
    }

    /// Lists static path reads, including accesses inside interpolations.
    /// An access may appear more than once if the expression reads it repeatedly.
    pub fn path_accesses(&self) -> impl Iterator<Item = PathAccess<PathId>> + use<> {
        let mut accesses = SmallVec::<[_; 4]>::new();
        self.collect_path_accesses(&mut accesses);
        accesses.into_iter()
    }

    fn collect_path_accesses(&self, accesses: &mut SmallVec<[PathAccess<PathId>; 4]>) {
        match self {
            Self::Direct(path) => accesses.push(PathAccess::whole(*path)),
            Self::Localize { .. } => accesses.push(PathAccess::whole(PathId::LOCALE_REV)),
            Self::StackOps(code) | Self::Format(code) => {
                if let Some((channel, base)) = code.channel.zip(code.deps.first().copied()) {
                    accesses.push(PathAccess {
                        base,
                        channel: Some(channel),
                    });
                } else {
                    for segment in code.operands.iter() {
                        segment.collect_path_accesses(accesses);
                    }
                }
            }
        }
    }

    /// Localizes a literal key with no attributes or arguments.
    pub fn localize_literal(key: impl Into<SmolStr>) -> Self {
        Self::Localize {
            key: key.into(),
            attr: None,
            args: Default::default(),
            fallback: None,
        }
    }

    /// Visits every translation lookup in the expression.
    pub fn visit_localizations<'a>(&'a self, mut visit: impl FnMut(LocalizationCall<'a>)) {
        self.walk_localizations(&mut visit);
    }

    fn walk_localizations<'a>(&'a self, visit: &mut impl FnMut(LocalizationCall<'a>)) {
        match self {
            Self::Direct(_) => {}
            Self::StackOps(code) | Self::Format(code) => {
                for operand in code.operands.iter() {
                    operand.walk_localizations(visit);
                }
            }
            Self::Localize { key, attr, .. } => visit(LocalizationCall {
                key,
                attr: attr.as_deref(),
                domain: None,
                names: &[],
                has_context: false,
                has_plural: false,
                inline_count: 0,
                range: None,
            }),
        }
    }

    /// Sets the fallback for translations anywhere in the expression.
    pub fn set_fallback(&mut self, fallback: Option<&str>) {
        match self {
            Self::Direct(_) => {}
            Self::StackOps(code) | Self::Format(code) => {
                for operand in Arc::make_mut(&mut code.operands) {
                    operand.set_fallback(fallback);
                }
            }
            Self::Localize { fallback: text, .. } => *text = fallback.map(SmolStr::new),
        }
    }

    /// Reports a statically known result kind, when available.
    pub fn static_kind(
        &self,
        mut declared_kind: impl FnMut(PathId) -> Option<ValueKind>,
    ) -> Option<ValueKind> {
        match self {
            Self::Direct(path) => declared_kind(*path),
            Self::Format(_) | Self::Localize { .. } => Some(ValueKind::Str),
            Self::StackOps(code) if code.channel.is_some() => Some(ValueKind::F64),
            Self::StackOps(code) => code.literal.as_ref().map(value_kind),
        }
    }

    /// Evaluates against dense path slots. Missing paths and invalid operands yield `Null`.
    pub fn evaluate(
        &self,
        values: &[UiValue],
        localizer: Option<&dyn Localizer>,
        scratch: &mut EvalScratch,
        previous: Option<&UiValue>,
    ) -> UiValue {
        self.evaluate_limited(
            ValueSlots::dense(values),
            localizer,
            scratch,
            previous,
            usize::MAX,
        )
        .unwrap_or(UiValue::Null)
    }

    /// Evaluates the expression and reports invalid operands.
    pub fn try_evaluate(
        &self,
        values: &[UiValue],
        localizer: Option<&dyn Localizer>,
        scratch: &mut EvalScratch,
    ) -> Result<UiValue, EvalError> {
        self.evaluate_limited(
            ValueSlots::dense(values),
            localizer,
            scratch,
            None,
            usize::MAX,
        )
    }

    /// Evaluates the expression, preserving null results.
    pub fn evaluate_outcome(
        &self,
        values: &[UiValue],
        localizer: Option<&dyn Localizer>,
        scratch: &mut EvalScratch,
    ) -> Result<EvalOutcome, EvalError> {
        match self.try_evaluate(values, localizer, scratch)? {
            UiValue::Null => Ok(EvalOutcome::Null),
            value => Ok(EvalOutcome::Value(value)),
        }
    }

    pub(crate) fn evaluate_limited(
        &self,
        values: ValueSlots<'_>,
        localizer: Option<&dyn Localizer>,
        scratch: &mut EvalScratch,
        previous: Option<&UiValue>,
        max_bytes: usize,
    ) -> Result<UiValue, EvalError> {
        let value = match self {
            Self::Direct(path) => values.read(*path)?.clone(),
            Self::StackOps(code) => code.value(values)?,
            Self::Format(_) | Self::Localize { .. } => {
                scratch.text.clear();
                scratch.append(self, values, localizer, max_bytes)?;
                return Ok(UiValue::Str(match previous {
                    Some(UiValue::Str(previous)) if previous.as_ref() == scratch.text => {
                        Arc::clone(previous)
                    }
                    _ => Arc::from(scratch.text.as_str()),
                }));
            }
        };
        if value.as_str().is_some_and(|text| text.len() > max_bytes) {
            return Err(EvalError::StringLimit);
        }
        Ok(value)
    }
}

impl ExprCode {
    fn value(&self, values: ValueSlots<'_>) -> Result<UiValue, EvalError> {
        match self.channel.zip(self.deps.first().copied()) {
            Some((channel, path)) => {
                Ok(channel.project(values.read(path)?).unwrap_or(UiValue::Null))
            }
            None => Ok(self.literal.clone().unwrap_or(UiValue::Null)),
        }
    }
}

impl EvalScratch {
    fn append(
        &mut self,
        expr: &CompiledExpr,
        values: ValueSlots<'_>,
        localizer: Option<&dyn Localizer>,
        limit: usize,
    ) -> Result<(), EvalError> {
        let mut out = BoundedText {
            text: &mut self.text,
            end: limit,
        };
        match expr {
            CompiledExpr::Direct(path) => write_format_segment(&mut out, values.read(*path)?),
            CompiledExpr::StackOps(code) => write_format_segment(&mut out, &code.value(values)?),
            CompiledExpr::Format(code) => {
                if code.channel.is_some() {
                    return Err(EvalError::StringLimit);
                }
                if let Some(value) = &code.literal {
                    write_format_segment(&mut out, value)?;
                }
                for operand in code.operands.iter() {
                    self.append(operand, values, localizer, limit)?;
                }
                Ok(())
            }
            CompiledExpr::Localize {
                key,
                attr,
                fallback,
                ..
            } => {
                let request = L10nRequest {
                    key,
                    attr: attr.as_deref(),
                    domain: None,
                    context: None,
                    plural: None,
                    names: &[],
                    values: &[],
                };
                self.localized.clear();
                if localizer.is_some_and(|host| host.format(&request, &mut self.localized)) {
                    let result = out.write_str(&self.localized);
                    if self.localized.len() > limit {
                        self.localized = String::new();
                    }
                    result?;
                } else {
                    if self.localized.len() > limit {
                        self.localized = String::new();
                    }
                    out.write_str(fallback.as_deref().unwrap_or(key))?;
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
/// An expression failed within one of the evaluator's checked domains.
#[non_exhaustive]
pub enum EvalError {
    #[error("{0}")]
    /// Evaluation failed.
    Arithmetic(EvalFault),
    #[error("expression exceeded the string byte limit")]
    /// Formatted output exceeded the string budget.
    StringLimit,
    #[error("unsigned operand cannot be represented exactly as binary64")]
    /// An unsigned operand cannot be represented exactly for this operation.
    InexactUnsigned,
    #[error("invalid dynamic operand in expression")]
    /// The operand kind or domain is invalid for the operation.
    InvalidOperand,
    #[error("expression exceeded the list scan limit")]
    /// The list operation exhausted its scan budget.
    ListScanLimit,
}

#[derive(Debug, Clone, PartialEq)]
/// The result of evaluating an expression with its arithmetic status.
pub enum EvalOutcome {
    /// A non-null result.
    Value(UiValue),
    /// A successful null result.
    Null,
    /// An arithmetic operation failed.
    Fault(EvalFault),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
/// A failed expression evaluation exposed to runtime diagnostics.
#[non_exhaustive]
pub enum EvalFault {
    #[error("division or remainder by zero")]
    /// Division or remainder used a zero divisor.
    ZeroDivisor,
    #[error("integer arithmetic overflow")]
    /// Checked integer arithmetic overflowed.
    IntegerOverflow,
    #[error("nonfinite arithmetic result")]
    /// Floating-point arithmetic produced a non-finite value.
    NonFinite,
    #[error("inverted clamp bounds")]
    /// The lower clamp bound exceeded the upper bound.
    InvertedClamp,
    /// A verified expression could not be evaluated.
    #[error("invalid verified expression")]
    InvalidExpression,
    /// A required input was unavailable.
    #[error("expression input is unavailable")]
    MissingInput,
    /// An input or operation had an incompatible type.
    #[error("expression value has an incompatible type")]
    IncompatibleType,
    /// A projection was outside the bounds of its input.
    #[error("expression projection is out of bounds or uninitialized")]
    OutOfBounds,
    /// Arithmetic exceeded the supported domain.
    #[error("expression arithmetic exceeds its domain")]
    ArithmeticDomain,
    /// The evaluation ran out of scratch capacity.
    #[error("expression scratch capacity is exhausted")]
    ScratchExhausted,
    /// The evaluation exceeded an active sandbox limit.
    #[error("expression exceeds the active sandbox budget")]
    BudgetExceeded,
    /// The localized expression could not be resolved.
    #[error("expression localization failed")]
    Localization,
}

impl From<fmt::Error> for EvalError {
    fn from(_: fmt::Error) -> Self {
        Self::StringLimit
    }
}

struct BoundedText<'a> {
    text: &'a mut String,
    end: usize,
}

pub(crate) fn write_format_segment(out: &mut impl Write, value: &UiValue) -> Result<(), EvalError> {
    match value {
        UiValue::I64(value) => write!(out, "{value}"),
        UiValue::U64(value) => write!(out, "{value}"),
        UiValue::F64(value) if value.is_finite() => write!(out, "{value}"),
        UiValue::Str(value) => out.write_str(value),
        _ => return Err(EvalError::InvalidOperand),
    }?;
    Ok(())
}

impl Write for BoundedText<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if text.len() > self.end.saturating_sub(self.text.len()) {
            return Err(fmt::Error);
        }
        self.text.push_str(text);
        Ok(())
    }
}
