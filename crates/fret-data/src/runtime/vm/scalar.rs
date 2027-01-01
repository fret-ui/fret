use core::cmp::Ordering;

use fret_core::layout::{
    CalcLengths, CalcOp, CalcOperator, Length, RepetitionCount, ViewportMetrics,
};
use fret_loader::{
    expr_dag::*,
    ink_and_text::{
        LEN_TAG_DP, LEN_TAG_PX, LEN_TAG_REM, LEN_TAG_VH, LEN_TAG_VMAX, LEN_TAG_VMIN, LEN_TAG_VW,
    },
    type_table::*,
};
use fret_render::{Color, GradientStop, oklab_to_linear_srgb};

use super::text::concat;
use super::value::{Payload, Read, Scope, is_nullable};
use super::{Operands, Register, ValSlot, VmFault, VmResult};

const LENGTH_PERCENT: u32 = 6;
const MAX_TRACK_REPEAT: u16 = 64;
const MAX_STOPS: usize = 8;

/// The ABI's length units with percentages expressed from zero to one hundred.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum LengthUnit {
    Px,
    Dp,
    Rem,
    Percent,
    Vw,
    Vh,
    Vmin,
    Vmax,
}

const UNITS: [LengthUnit; 8] = [
    LengthUnit::Px,
    LengthUnit::Dp,
    LengthUnit::Rem,
    LengthUnit::Percent,
    LengthUnit::Vw,
    LengthUnit::Vh,
    LengthUnit::Vmin,
    LengthUnit::Vmax,
];

impl LengthUnit {
    fn core(self, n: f32, density: super::UnitScale) -> Length {
        match self {
            Self::Px => Length::Px(n),
            Self::Dp => Length::Px(n * density.dp),
            Self::Rem => Length::Rem(n * density.rem),
            Self::Percent => Length::Percent(n),
            Self::Vw => Length::Vw(n),
            Self::Vh => Length::Vh(n),
            Self::Vmin => Length::Vmin(n),
            Self::Vmax => Length::Vmax(n),
        }
    }

    pub(in crate::runtime) fn tag(self) -> u32 {
        match self {
            Self::Px => LEN_TAG_PX,
            Self::Dp => LEN_TAG_DP,
            Self::Rem => LEN_TAG_REM,
            Self::Percent => LENGTH_PERCENT,
            Self::Vw => LEN_TAG_VW,
            Self::Vh => LEN_TAG_VH,
            Self::Vmin => LEN_TAG_VMIN,
            Self::Vmax => LEN_TAG_VMAX,
        }
    }

    fn from_tag(tag: u32) -> Option<Self> {
        UNITS.into_iter().find(|unit| unit.tag() == tag)
    }

    pub(in crate::runtime) fn viewport(self) -> bool {
        matches!(self, Self::Vw | Self::Vh | Self::Vmin | Self::Vmax)
    }
}

/// Linear values stay in-register. Nonlinear expressions reference earlier DAG slots.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) enum LengthValue<'a> {
    Unit(LengthUnit, f32),
    Linear([f32; 8]),
    Calc(CalcOperator, [Register; 3]),
    Stored(&'a fret_core::UiValue),
}

pub(crate) fn is_portable_length(length: Length, allow_auto: bool) -> bool {
    if length == Length::Auto {
        return allow_auto;
    }
    LengthValue::from_core(length).is_ok()
}

impl LengthValue<'_> {
    pub(in crate::runtime) fn from_bits(bits: u64) -> Option<Self> {
        let unit = LengthUnit::from_tag((bits >> 32) as u32)?;
        Some(Self::Unit(unit, f32::from_bits(bits as u32)))
    }

    /// Decode the verified, unit-sorted terms of a static typography length.
    pub(in crate::runtime) fn from_pool(
        bundle: &super::FretBundle,
        (unit, bits): (u32, u32),
    ) -> Option<Self> {
        use fret_loader::{LEN_TAG_STATIC_CALC, SafeBytes, SectionKind};
        if unit != LEN_TAG_STATIC_CALC {
            return Self::from_bits(u64::from(unit) << 32 | u64::from(bits));
        }
        let pool = SafeBytes::new(bundle.section(SectionKind::SizingAndCalcPool)?);
        let mut offset = 16 + pool.u32_le(0)? as usize * 24;
        for index in 0..=bits {
            let count = usize::from(pool.u8_at(offset)?);
            offset += 4;
            if index == bits {
                let mut terms = [0.; 8];
                for term in pool.slice(offset, count * 8)?.as_chunks::<8>().0 {
                    let raw = SafeBytes::new(term);
                    let unit = LengthUnit::from_tag(raw.u32_le(0)?)?;
                    terms[UNITS.iter().position(|&lane| lane == unit)?] = raw.f32_le(4)?;
                }
                return Self::normalize(terms).ok();
            }
            offset += count * 8;
        }
        None
    }

    pub(in crate::runtime) fn terms(self) -> impl Iterator<Item = (LengthUnit, f32)> {
        let (terms, single) = match self {
            Self::Unit(unit, value) => (self.lanes(), (value == 0.0).then_some(unit)),
            Self::Linear(terms) => (terms, None),
            Self::Calc(..) | Self::Stored(_) => ([0.; 8], None),
        };
        UNITS
            .into_iter()
            .zip(terms)
            .filter(move |(unit, value)| *value != 0.0 || single == Some(*unit))
    }

    pub(in crate::runtime) fn to_core(self, density: super::UnitScale) -> Option<Length> {
        if self.is_calc() {
            return None;
        }
        let Self::Unit(unit, value) = self else {
            // Px and dp can share a single logical-pixel projection.
            if self
                .terms()
                .all(|(unit, _)| matches!(unit, LengthUnit::Px | LengthUnit::Dp))
            {
                return self
                    .pixels(None, density)
                    .ok()
                    .and_then(|px| finite_f32(px).ok())
                    .map(Length::Px);
            }
            return None;
        };
        let length = unit.core(value, density);
        match length {
            Length::Px(px) if !px.is_finite() => None,
            _ if unit == LengthUnit::Dp && density.dp <= 0.0 => None,
            _ => value.is_finite().then_some(length),
        }
    }

    pub(in crate::runtime) fn core_terms(
        self,
        density: super::UnitScale,
    ) -> impl Iterator<Item = Length> {
        self.terms().map(move |(unit, n)| unit.core(n, density))
    }

    pub(in crate::runtime) fn from_core(length: Length) -> VmResult<Self> {
        let (unit, value) = match length {
            Length::Px(v) => (LengthUnit::Px, v),
            Length::Rem(v) => (LengthUnit::Rem, v),
            Length::Percent(v) => (LengthUnit::Percent, v),
            Length::Vw(v) => (LengthUnit::Vw, v),
            Length::Vh(v) => (LengthUnit::Vh, v),
            Length::Vmin(v) => (LengthUnit::Vmin, v),
            Length::Vmax(v) => (LengthUnit::Vmax, v),
            _ => return Err(VmFault::Type),
        };
        if !value.is_finite() {
            return Err(VmFault::Arithmetic);
        }
        Ok(Self::Unit(unit, value))
    }

    pub(in crate::runtime) fn has_percent(self) -> bool {
        self.is_calc() || self.terms().any(|(unit, _)| unit == LengthUnit::Percent)
    }

    pub(in crate::runtime) fn linear(self) -> Option<LengthValue<'static>> {
        match self {
            Self::Unit(unit, n) => Some(LengthValue::Unit(unit, n)),
            Self::Linear(terms) => Some(LengthValue::Linear(terms)),
            _ => None,
        }
    }

    pub(in crate::runtime) fn is_calc(self) -> bool {
        matches!(self, Self::Calc(..) | Self::Stored(_))
    }

    pub(super) fn lanes(self) -> [f32; 8] {
        match self {
            Self::Unit(unit, value) => UNITS.map(|lane| if lane == unit { value } else { 0.0 }),
            Self::Linear(terms) => terms,
            Self::Calc(..) | Self::Stored(_) => {
                unreachable!("nonlinear length has no coefficients")
            }
        }
    }

    pub(super) fn normalize(terms: [f32; 8]) -> VmResult<Self> {
        let mut nonzero = UNITS
            .into_iter()
            .zip(terms)
            .filter(|&(_, term)| term != 0.0);
        let Some((unit, value)) = nonzero.next() else {
            return Ok(Self::Unit(LengthUnit::Px, 0.0));
        };
        if !terms.into_iter().all(f32::is_finite) {
            return Err(VmFault::Arithmetic);
        }
        Ok(if nonzero.next().is_none() {
            Self::Unit(unit, value)
        } else {
            Self::Linear(terms)
        })
    }

    pub(super) fn check(self, scope: Scope<'_>) -> VmResult<Self> {
        if self.is_calc() {
            return Ok(self);
        }
        if !self.lanes().into_iter().all(f32::is_finite) {
            return Err(VmFault::Arithmetic);
        }
        if scope.is_mod && self.terms().any(|(unit, _)| unit.viewport()) {
            return Err(VmFault::Type);
        }
        Ok(self)
    }

    fn combine(self, other: Self, subtract: bool) -> VmResult<Self> {
        let sign = if subtract { -1.0 } else { 1.0 };
        if let (Self::Unit(a, x), Self::Unit(b, y)) = (self, other)
            && a == b
        {
            return Ok(Self::Unit(a, finite_f32(f64::from(x + sign * y))?));
        }
        let mut lanes = self.lanes();
        for (a, b) in lanes.iter_mut().zip(other.lanes()) {
            *a += sign * b;
        }
        Self::normalize(lanes)
    }

    fn scale(self, factor: f64, divide: bool) -> VmResult<Self> {
        let factor = finite(factor)?;
        let scale = |x: f32| {
            let x = f64::from(x);
            if divide { x / factor } else { x * factor }
        };
        match self {
            Self::Unit(unit, value) => Ok(Self::Unit(unit, finite_f32(scale(value))?)),
            Self::Linear(terms) => Self::normalize(terms.map(|value| scale(value) as f32)),
            Self::Calc(..) | Self::Stored(_) => Err(VmFault::Type),
        }
    }

    fn absolute(self, scope: Scope<'_>) -> VmResult<Self> {
        match self {
            Self::Unit(unit, value) => Ok(Self::Unit(unit, value.abs())),
            linear => {
                if linear.pixels_with(
                    scope.inputs.viewport(),
                    scope.inputs.root_font_size(),
                    scope.inputs.density(),
                )? < 0.0
                {
                    linear.scale(-1.0, false)
                } else {
                    Ok(linear)
                }
            }
        }
    }

    pub(in crate::runtime) fn pixels(
        self,
        viewport: Option<ViewportMetrics>,
        density: super::UnitScale,
    ) -> VmResult<f64> {
        self.pixels_with(viewport, viewport.map(|v| v.root_font_size()), density)
    }

    pub(in crate::runtime) fn pixels_with(
        self,
        viewport: Option<ViewportMetrics>,
        root_font_size: Option<f32>,
        density: super::UnitScale,
    ) -> VmResult<f64> {
        if self.is_calc() {
            return Err(VmFault::Type);
        }
        let mut pixels = 0.0;
        for (unit, coefficient) in self.terms() {
            let factor = match unit {
                LengthUnit::Px => 1.0,
                LengthUnit::Dp => density_scale(density.dp)?,
                LengthUnit::Rem => {
                    let root_font_size = root_font_size
                        .or_else(|| viewport.map(|v| v.root_font_size()))
                        .ok_or(VmFault::MissingInput)?;
                    density_scale(root_font_size)? * density_scale(density.rem)?
                }
                LengthUnit::Percent => return Err(VmFault::Type),
                unit => {
                    let [w, h] = viewport.ok_or(VmFault::MissingInput)?.size().map(f64::from);
                    if ![w, h].into_iter().all(|x| x.is_finite() && x >= 0.0) {
                        return Err(VmFault::Arithmetic);
                    }
                    (match unit {
                        LengthUnit::Vw => w,
                        LengthUnit::Vh => h,
                        LengthUnit::Vmin => w.min(h),
                        LengthUnit::Vmax => w.max(h),
                        _ => return Err(VmFault::Type),
                    }) / 100.0
                }
            };
            pixels += f64::from(coefficient) * factor;
        }
        finite(pixels)
    }

    fn commensurable(self, other: Self) -> VmResult<(f64, f64)> {
        match (self, other) {
            (Self::Unit(a, x), Self::Unit(b, y)) if a == b && a != LengthUnit::Percent => {
                Ok((f64::from(x), f64::from(y)))
            }
            _ => Err(VmFault::Type),
        }
    }

    pub(super) fn compare_with(
        self,
        other: Self,
        viewport: Option<ViewportMetrics>,
        root_font_size: Option<f32>,
        density: super::UnitScale,
    ) -> VmResult<(f64, f64)> {
        if self.has_percent() || other.has_percent() {
            return Err(VmFault::Type);
        }
        if viewport.is_none()
            && let Ok(values) = self.commensurable(other)
        {
            return Ok(values);
        }
        Ok((
            self.pixels_with(viewport, root_font_size, density)?,
            other.pixels_with(viewport, root_font_size, density)?,
        ))
    }
}

fn density_scale(value: f32) -> VmResult<f64> {
    (value.is_finite() && value > 0.0)
        .then_some(f64::from(value))
        .ok_or(VmFault::Arithmetic)
}

impl Scope<'_> {
    pub(super) fn length<'a>(self, value: LengthValue<'a>) -> VmResult<LengthValue<'a>> {
        value.check(self)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) enum SizeAtom<L, Limit = ()> {
    Auto,
    Fit,
    Fr(f32),
    FlexFit(f32),
    SplitLead,
    Limit(Limit),
    Length(L),
}

impl SizeAtom<LengthValue<'_>> {
    // This wire sentinel may occur in an operand register, never in a simple axis.
    #[allow(non_upper_case_globals)]
    pub(super) const Unbounded: Self = Self::Limit(());

    pub(super) fn checked(self, scope: Scope<'_>) -> VmResult<Self> {
        match self {
            Self::Fr(value) => Ok(Self::Fr(weight(f64::from(value))?)),
            Self::FlexFit(value) => Ok(Self::FlexFit(weight(f64::from(value))?)),
            Self::Length(value) => Ok(Self::Length(scope.length(value)?)),
            _ => Ok(self),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) enum UpperBound<L> {
    Finite(L),
    Unbounded,
}

impl<L> UpperBound<L> {
    pub(in crate::runtime) fn finite(self) -> Option<L> {
        match self {
            Self::Finite(value) => Some(value),
            Self::Unbounded => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) enum SizeValue<L> {
    Simple(SizeAtom<L, core::convert::Infallible>),
    LengthClamp {
        min: L,
        preferred: L,
        max: UpperBound<L>,
    },
    FrClamp {
        min: L,
        fr: f32,
        max: UpperBound<L>,
    },
    BoundedFit {
        min: L,
        max: UpperBound<L>,
    },
    ShrinkableFit {
        min: L,
    },
}

impl<L> SizeValue<L> {
    pub(in crate::runtime) fn try_map<T>(
        self,
        mut map: impl FnMut(L) -> Option<T>,
    ) -> Option<SizeValue<T>> {
        use SizeValue::*;
        fn bound<L, T>(
            limit: UpperBound<L>,
            project: &mut impl FnMut(L) -> Option<T>,
        ) -> Option<UpperBound<T>> {
            Some(match limit {
                UpperBound::Finite(value) => UpperBound::Finite(project(value)?),
                UpperBound::Unbounded => UpperBound::Unbounded,
            })
        }
        Some(match self {
            Simple(atom) => Simple(match atom {
                SizeAtom::Length(value) => SizeAtom::Length(map(value)?),
                SizeAtom::Auto => SizeAtom::Auto,
                SizeAtom::Fit => SizeAtom::Fit,
                SizeAtom::Fr(n) => SizeAtom::Fr(n),
                SizeAtom::FlexFit(n) => SizeAtom::FlexFit(n),
                SizeAtom::SplitLead => SizeAtom::SplitLead,
            }),
            LengthClamp {
                min,
                preferred,
                max,
            } => LengthClamp {
                min: map(min)?,
                preferred: map(preferred)?,
                max: bound(max, &mut map)?,
            },
            FrClamp { min, fr, max } => FrClamp {
                min: map(min)?,
                fr,
                max: bound(max, &mut map)?,
            },
            BoundedFit { min, max } => BoundedFit {
                min: map(min)?,
                max: bound(max, &mut map)?,
            },
            ShrinkableFit { min } => ShrinkableFit { min: map(min)? },
        })
    }
}

impl<'a> TryFrom<SizeAtom<LengthValue<'a>>> for SizeValue<LengthValue<'a>> {
    type Error = VmFault;

    fn try_from(atom: SizeAtom<LengthValue<'a>>) -> VmResult<Self> {
        use SizeAtom::*;
        Ok(Self::Simple(match atom {
            Auto => Auto,
            Fit => Fit,
            Fr(n) => Fr(n),
            FlexFit(n) => FlexFit(n),
            SplitLead => SplitLead,
            Length(length) => Length(length),
            Limit(()) => return Err(VmFault::Type),
        }))
    }
}

impl<'a> TryFrom<[SizeAtom<LengthValue<'a>>; 3]> for SizeValue<LengthValue<'a>> {
    type Error = VmFault;

    fn try_from(bounds: [SizeAtom<LengthValue<'a>>; 3]) -> VmResult<Self> {
        use SizeAtom::*;
        let [Length(min), preferred, max] = bounds else {
            return Err(VmFault::Type);
        };
        let max = match max {
            Length(length) => UpperBound::Finite(length),
            Limit(()) => UpperBound::Unbounded,
            Fr(1.0) if preferred == Fit => return Ok(Self::ShrinkableFit { min }),
            _ => return Err(VmFault::Type),
        };
        Ok(match preferred {
            Length(preferred) => Self::LengthClamp {
                min,
                preferred,
                max,
            },
            Fr(fr) => Self::FrClamp { min, fr, max },
            Fit => Self::BoundedFit { min, max },
            _ => return Err(VmFault::Type),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) enum TrackBreadth<'a> {
    Auto,
    Fit,
    Length(LengthValue<'a>),
    Fraction(f32),
    FitContent(LengthValue<'a>),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) struct TrackValue<'a> {
    pub(in crate::runtime) min: TrackBreadth<'a>,
    pub(in crate::runtime) max: TrackBreadth<'a>,
    pub(in crate::runtime) repeat: RepetitionCount,
}

impl TrackValue<'_> {
    pub(super) fn checked(self, scope: Scope<'_>) -> VmResult<Self> {
        if matches!(self.repeat, RepetitionCount::Count(n) if !(1..=MAX_TRACK_REPEAT).contains(&n))
            || !matches!(
                self.min,
                TrackBreadth::Auto | TrackBreadth::Fit | TrackBreadth::Length(_)
            )
        {
            return Err(VmFault::Bounds);
        }
        let check = |breadth| match breadth {
            TrackBreadth::Length(value) => Ok(TrackBreadth::Length(scope.length(value)?)),
            TrackBreadth::FitContent(value) if !value.has_percent() => {
                Ok(TrackBreadth::FitContent(scope.length(value)?))
            }
            TrackBreadth::FitContent(_) => Err(VmFault::Type),
            TrackBreadth::Fraction(value) => Ok(TrackBreadth::Fraction(weight(f64::from(value))?)),
            _ => Ok(breadth),
        };
        Ok(Self {
            min: check(self.min)?,
            max: check(self.max)?,
            repeat: self.repeat,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Track<'a> {
    Simple(SizeAtom<LengthValue<'a>>),
    FitContent(Register),
    MinMax([Register; 2]),
    Repeat {
        count: RepetitionCount,
        track: Register,
    },
    Stored(&'a fret_core::value::UiValue),
}

fn combine_repeats(outer: RepetitionCount, inner: RepetitionCount) -> VmResult<RepetitionCount> {
    use RepetitionCount::Count;
    match (outer, inner) {
        (Count(1), count) | (count, Count(1)) => Ok(count),
        (Count(a), Count(b)) => a.checked_mul(b).map(Count).ok_or(VmFault::Bounds),
        _ => Err(VmFault::Bounds),
    }
}

impl<'a> Track<'a> {
    pub(super) fn from_atom(atom: SizeAtom<LengthValue<'a>>) -> VmResult<TrackValue<'a>> {
        let (min, max) = match atom {
            SizeAtom::Auto => (TrackBreadth::Auto, TrackBreadth::Auto),
            SizeAtom::Fit => (TrackBreadth::Fit, TrackBreadth::Fit),
            SizeAtom::Fr(weight) => (
                TrackBreadth::Length(LengthValue::Unit(LengthUnit::Px, 0.0)),
                TrackBreadth::Fraction(weight),
            ),
            SizeAtom::Length(length) => {
                (TrackBreadth::Length(length), TrackBreadth::Length(length))
            }
            _ => return Err(VmFault::Type),
        };
        Ok(TrackValue {
            min,
            max,
            repeat: RepetitionCount::Count(1),
        })
    }

    pub(super) fn project(self, read: Read<'_, 'a>) -> VmResult<TrackValue<'a>> {
        let mut value = self;
        let mut repeat = RepetitionCount::Count(1);
        for _ in 0..super::MAX_DAG_LEN {
            let result = match value {
                Self::Simple(atom) => Self::from_atom(atom)?,
                Self::FitContent(index) => {
                    let Payload::Length(value) = read.reg(index)?.get()? else {
                        return Err(VmFault::Type);
                    };
                    TrackValue {
                        min: TrackBreadth::Auto,
                        max: TrackBreadth::FitContent(value),
                        repeat: RepetitionCount::Count(1),
                    }
                }
                Self::MinMax([a, b]) => TrackValue {
                    min: Self::bound(read.reg(a)?.get()?, read.scope)?,
                    max: Self::bound(read.reg(b)?.get()?, read.scope)?,
                    repeat: RepetitionCount::Count(1),
                },
                Self::Repeat { count, track } => {
                    repeat = combine_repeats(repeat, count)?;
                    let Payload::Track(next) = read.reg(track)?.get()? else {
                        return Err(VmFault::Type);
                    };
                    value = next;
                    continue;
                }
                Self::Stored(track) => super::stored::decode_track(track, read.scope)?,
            };
            return TrackValue {
                repeat: combine_repeats(repeat, result.repeat)?,
                ..result
            }
            .checked(read.scope);
        }
        Err(VmFault::Bounds)
    }

    fn bound(value: Payload<'a>, scope: Scope<'a>) -> VmResult<TrackBreadth<'a>> {
        let track = match value {
            Payload::Length(value) => return Ok(TrackBreadth::Length(value)),
            Payload::Track(Self::Simple(value)) => return Ok(Self::from_atom(value)?.max),
            Payload::Track(Self::Stored(value)) => super::stored::decode_track(value, scope)?,
            _ => return Err(VmFault::Type),
        };
        if track.repeat == RepetitionCount::Count(1)
            && (track.min == track.max
                || matches!(
                    (track.min, track.max),
                    (
                        TrackBreadth::Length(LengthValue::Unit(LengthUnit::Px, 0.0)),
                        TrackBreadth::Fraction(_),
                    )
                ))
        {
            return Ok(track.max);
        }
        Err(VmFault::Type)
    }
}

pub(super) fn sizing_bits<'a>(scope: Scope<'a>, ty: u16, bits: u64) -> VmResult<Payload<'a>> {
    if let Some(length) = LengthValue::from_bits(bits) {
        let length = scope.length(length)?;
        return match ty {
            TY_LENGTH_ID => Ok(Payload::Length(length)),
            TY_SIZE_SPEC_ID => Ok(Payload::Size(SizeAtom::Length(length))),
            TY_TRACK_SIZE_ID => Ok(Payload::Track(Track::Simple(SizeAtom::Length(length)))),
            _ => Err(VmFault::Type),
        };
    }
    let code = (bits >> 32) as u32;
    let number = f32::from_bits(bits as u32);
    let atom = match (code, number) {
        (0, 0.0) => SizeAtom::Auto,
        (1, 0.0) => SizeAtom::Fit,
        (2, n) => SizeAtom::Fr(weight(f64::from(n))?),
        (7, 0.0) => SizeAtom::SplitLead,
        (8, 0.0) => SizeAtom::Unbounded,
        _ => return Err(VmFault::Type),
    };
    match ty {
        TY_SIZE_SPEC_ID => Ok(Payload::Size(atom)),
        TY_TRACK_SIZE_ID => {
            Track::from_atom(atom)?;
            Ok(Payload::Track(Track::Simple(atom)))
        }
        _ => Err(VmFault::Type),
    }
}

fn finite(value: f64) -> VmResult<f64> {
    value.is_finite().then_some(value).ok_or(VmFault::NonFinite)
}

fn finite_f32(value: f64) -> VmResult<f32> {
    let value = value as f32;
    value.is_finite().then_some(value).ok_or(VmFault::NonFinite)
}

fn weight(value: f64) -> VmResult<f32> {
    finite_f32(finite(value)?.max(0.0))
}

fn number(slot: ValSlot<'_>) -> VmResult<f64> {
    match (slot.ty.id, slot.get()?) {
        (TY_INT_ID, Payload::Int(value)) => Ok(value as f64),
        (TY_NUMBER_ID | TY_RATIO_ID, Payload::Float(value)) => Ok(value),
        _ => Err(VmFault::Type),
    }
}

fn angular_number(slot: ValSlot<'_>) -> VmResult<f64> {
    if let (TY_ANGLE_ID, Payload::Float(angle)) = (slot.ty.id, slot.get()?) {
        Ok(angle)
    } else {
        number(slot)
    }
}

fn floating<'a>(x: Operands<'_, 'a>, ty: u16, value: f64) -> VmResult<Payload<'a>> {
    if x.out.id != ty {
        return Err(VmFault::Type);
    }
    Ok(Payload::Float(finite(value)?))
}

fn typed<'a>(x: Operands<'_, 'a>, ty: u16, value: Payload<'a>) -> VmResult<Payload<'a>> {
    if x.out.id != ty {
        return Err(VmFault::Type);
    }
    Ok(value)
}

pub(super) fn arithmetic<'a>(
    x: Operands<'_, 'a>,
    tree: &mut super::Scratch<'_>,
) -> VmResult<Payload<'a>> {
    x.scalar_flow()?;
    let [_, _, mode] = x.op.operands;
    let a = x.arg(0)?;
    match mode {
        ARITH_SIZE_MODE_BASE..=ARITH_SIZE_MODE_END => size(x, mode - ARITH_SIZE_MODE_BASE),
        ARITH_ADD..=ARITH_REM | ARITH_LT..=ARITH_GE => {
            x.shape(3, 0)?;
            binary(x, a, x.arg(1)?, mode)
        }
        ARITH_MIN | ARITH_MAX => clamp(x),
        ARITH_HYPOT => {
            x.shape(3, 0)?;
            let a = finite(number(a)?)?;
            let b = finite(number(x.arg(1)?)?)?;
            floating(x, TY_NUMBER_ID, a.hypot(b))
        }
        ARITH_ATAN2 => {
            x.shape(3, 0)?;
            floating(x, TY_ANGLE_ID, number(a)?.atan2(number(x.arg(1)?)?))
        }
        ARITH_CONCAT => {
            x.shape(3, 0)?;
            typed(x, TY_STRING_ID, concat(x.read.scope, tree, a, x.arg(1)?)?)
        }
        ARITH_LERP | ARITH_INVERSE_LERP | ARITH_REMAP => interpolation(x, a, mode),
        _ => {
            x.shape(1, 2)?;
            unary(x, a, mode)
        }
    }
}

fn unary<'a>(x: Operands<'_, 'a>, a: ValSlot<'a>, mode: u16) -> VmResult<Payload<'a>> {
    let ty = a.ty.id;
    match mode {
        // Number loads reject NaN and infinity before arithmetic. Only this
        // explicit guard can turn the resulting NonFinite fault into false.
        ARITH_IS_FINITE if ty == TY_NUMBER_ID => {
            let finite = match a.get() {
                Ok(Payload::Float(n)) => n.is_finite(),
                Ok(_) => return Err(VmFault::Type),
                Err(VmFault::NonFinite) => false,
                Err(fault) => return Err(fault),
            };
            typed(x, TY_BOOL_ID, Payload::Bool(finite))
        }
        ARITH_NOT if ty == TY_BOOL_ID => {
            let Payload::Bool(value) = a.get()? else {
                return Err(VmFault::Type);
            };
            typed(x, TY_BOOL_ID, Payload::Bool(!value))
        }
        ARITH_NEG | ARITH_ABS => match a.get()? {
            Payload::Int(value) => {
                let value = if mode == ARITH_NEG {
                    value.checked_neg()
                } else {
                    value.checked_abs()
                }
                .ok_or(VmFault::IntegerOverflow)?;
                typed(x, TY_INT_ID, Payload::Int(value))
            }
            Payload::Length(value) if value.is_calc() && mode == ARITH_NEG => {
                calc(x, TY_LENGTH_ID, CalcOperator::Negate)
            }
            Payload::Length(value) => {
                let value = if mode == ARITH_NEG {
                    value.scale(-1.0, false)?
                } else {
                    value.absolute(x.read.scope)?
                };
                typed(x, TY_LENGTH_ID, Payload::Length(value))
            }
            Payload::Float(value)
                if matches!(
                    ty,
                    TY_NUMBER_ID | TY_RATIO_ID | TY_ANGLE_ID | TY_DURATION_ID
                ) =>
            {
                let out = if ty == TY_RATIO_ID && mode == ARITH_NEG {
                    TY_NUMBER_ID
                } else {
                    ty
                };
                floating(
                    x,
                    out,
                    if mode == ARITH_NEG {
                        -value
                    } else {
                        value.abs()
                    },
                )
            }
            _ => Err(VmFault::Type),
        },
        ARITH_ROUND | ARITH_FLOOR | ARITH_CEIL => match a.get()? {
            Payload::Int(value) => typed(x, TY_INT_ID, Payload::Int(value)),
            _ => {
                let value = number(a)?;
                floating(
                    x,
                    TY_NUMBER_ID,
                    match mode {
                        ARITH_ROUND => value.round(),
                        ARITH_FLOOR => value.floor(),
                        _ => value.ceil(),
                    },
                )
            }
        },
        ARITH_RATIO => floating(x, TY_RATIO_ID, number(a)?.clamp(0.0, 1.0)),
        ARITH_NUMBER => floating(x, TY_NUMBER_ID, number(a)?),
        ARITH_SQRT => {
            let value = finite(number(a)?)?;
            if value < 0.0 {
                return Err(VmFault::Arithmetic);
            }
            floating(x, TY_NUMBER_ID, value.sqrt())
        }
        ARITH_SIN => floating(x, TY_NUMBER_ID, angular_number(a)?.sin()),
        ARITH_COS => floating(x, TY_NUMBER_ID, angular_number(a)?.cos()),
        ARITH_PCT => typed(
            x,
            TY_LENGTH_ID,
            Payload::Length(LengthValue::Unit(
                LengthUnit::Percent,
                finite_f32(number(a)?)?,
            )),
        ),
        ARITH_LENGTH_TO_SIZE if ty == TY_LENGTH_ID => match a.get()? {
            Payload::Length(value) => {
                typed(x, TY_SIZE_SPEC_ID, Payload::Size(SizeAtom::Length(value)))
            }
            _ => Err(VmFault::Type),
        },
        ARITH_LENGTH_TO_TRACK if matches!(ty, TY_LENGTH_ID | TY_SIZE_SPEC_ID) => {
            let value = size_atom(a)?;
            Track::from_atom(value)?;
            typed(x, TY_TRACK_SIZE_ID, Payload::Track(Track::Simple(value)))
        }
        _ => Err(VmFault::Type),
    }
}

fn binary<'a>(
    x: Operands<'_, 'a>,
    a: ValSlot<'a>,
    b: ValSlot<'a>,
    mode: u16,
) -> VmResult<Payload<'a>> {
    let ordered = |order| {
        typed(
            x,
            TY_BOOL_ID,
            Payload::Bool(match mode {
                ARITH_LT => order == Ordering::Less,
                ARITH_LE => order != Ordering::Greater,
                ARITH_GT => order == Ordering::Greater,
                _ => order != Ordering::Less,
            }),
        )
    };
    let relation = matches!(mode, ARITH_LT..=ARITH_GE);
    if matches!(mode, ARITH_DIV | ARITH_REM)
        && matches!(
            b.get()?,
            Payload::Int(0) | Payload::Uint(0) | Payload::Float(0.0)
        )
    {
        return Err(VmFault::ZeroDivisor);
    }
    match (a.get()?, b.get()?) {
        (Payload::Int(a), Payload::Int(b)) if relation => ordered(a.cmp(&b)),
        (Payload::Uint(a), Payload::Uint(b)) if relation => ordered(a.cmp(&b)),
        (Payload::Int(a), Payload::Int(b)) if mode != ARITH_DIV => {
            let value = match mode {
                ARITH_ADD => a.checked_add(b),
                ARITH_SUB => a.checked_sub(b),
                ARITH_MUL => a.checked_mul(b),
                ARITH_REM => a.checked_rem(b),
                _ => None,
            }
            .ok_or(VmFault::IntegerOverflow)?;
            typed(x, TY_INT_ID, Payload::Int(value))
        }
        (Payload::Uint(a), Payload::Uint(b)) => {
            let value = match mode {
                ARITH_ADD => a.checked_add(b),
                ARITH_SUB => a.checked_sub(b),
                ARITH_MUL => a.checked_mul(b),
                ARITH_DIV => a.checked_div(b),
                ARITH_REM => a.checked_rem(b),
                _ => None,
            }
            .ok_or(VmFault::IntegerOverflow)?;
            typed(x, TY_U64_ID, Payload::Uint(value))
        }
        (Payload::Length(a), Payload::Length(b)) if a.is_calc() || b.is_calc() => {
            let op = match mode {
                ARITH_ADD => CalcOperator::Add,
                ARITH_SUB => CalcOperator::Subtract,
                _ => return Err(VmFault::Type),
            };
            calc(x, TY_LENGTH_ID, op)
        }
        (Payload::Length(length), _)
            if length.is_calc() && matches!(mode, ARITH_MUL | ARITH_DIV) =>
        {
            number(b)?;
            calc(
                x,
                TY_LENGTH_ID,
                if mode == ARITH_DIV {
                    CalcOperator::Divide
                } else {
                    CalcOperator::Multiply
                },
            )
        }
        (_, Payload::Length(length)) if length.is_calc() && mode == ARITH_MUL => {
            number(a)?;
            calc(x, TY_LENGTH_ID, CalcOperator::Multiply)
        }
        (Payload::Length(a), Payload::Length(b)) => match mode {
            ARITH_LT..=ARITH_GE => {
                let (a, b) = x.read.compare_lengths(a, b)?;
                ordered(a.partial_cmp(&b).ok_or(VmFault::Arithmetic)?)
            }
            ARITH_ADD | ARITH_SUB => typed(
                x,
                TY_LENGTH_ID,
                Payload::Length(a.combine(b, mode == ARITH_SUB)?),
            ),
            ARITH_DIV => {
                let (raw_a, raw_b) = a.commensurable(b)?;
                // Verify live unit resolution (e.g. zero-width viewport yields 0/0 -> NonFinite)
                // while keeping exact raw_a / raw_b free of scale-factor ULP drift.
                let (resolved_a, resolved_b) = x.read.compare_lengths(a, b)?;
                finite(resolved_a / resolved_b)?;
                floating(x, TY_NUMBER_ID, raw_a / raw_b)
            }
            _ => Err(VmFault::Type),
        },
        (Payload::Length(length), _) if matches!(mode, ARITH_MUL | ARITH_DIV) => typed(
            x,
            TY_LENGTH_ID,
            Payload::Length(length.scale(number(b)?, mode == ARITH_DIV)?),
        ),
        (_, Payload::Length(length)) if mode == ARITH_MUL => typed(
            x,
            TY_LENGTH_ID,
            Payload::Length(length.scale(number(a)?, false)?),
        ),
        (left, right) => {
            let (left, right, ty) = dimensional_numbers(a, b, left, right, mode)?;
            if relation {
                return ordered(left.partial_cmp(&right).ok_or(VmFault::Arithmetic)?);
            }
            let result = match mode {
                ARITH_ADD => left + right,
                ARITH_SUB => left - right,
                ARITH_MUL => left * right,
                ARITH_DIV => left / right,
                ARITH_REM => left % right,
                _ => return Err(VmFault::Type),
            };
            floating(x, ty, result)
        }
    }
}

fn dimensional_numbers(
    left: ValSlot<'_>,
    right: ValSlot<'_>,
    a: Payload<'_>,
    b: Payload<'_>,
    mode: u16,
) -> VmResult<(f64, f64, u16)> {
    let dimension = |ty| matches!(ty, TY_ANGLE_ID | TY_DURATION_ID);
    let (l, r) = (left.ty.id, right.ty.id);
    match (a, b) {
        (Payload::Float(a), Payload::Float(b)) if l == r && dimension(l) => match mode {
            ARITH_ADD | ARITH_SUB | ARITH_LT..=ARITH_GE => Ok((a, b, l)),
            ARITH_DIV => Ok((a, b, TY_NUMBER_ID)),
            _ => Err(VmFault::Type),
        },
        (Payload::Float(a), _) if dimension(l) && matches!(mode, ARITH_MUL | ARITH_DIV) => {
            Ok((a, number(right)?, l))
        }
        (_, Payload::Float(b)) if dimension(r) && mode == ARITH_MUL => Ok((number(left)?, b, r)),
        _ => Ok((number(left)?, number(right)?, TY_NUMBER_ID)),
    }
}

fn pick<'a>(
    read: Read<'_, 'a>,
    a: ValSlot<'a>,
    b: ValSlot<'a>,
    min: bool,
) -> VmResult<ValSlot<'a>> {
    let order = match (a.get()?, b.get()?) {
        (Payload::Int(a), Payload::Int(b)) => a.cmp(&b),
        (Payload::Float(a), Payload::Float(b)) => a.partial_cmp(&b).ok_or(VmFault::Arithmetic)?,
        (Payload::Length(a), Payload::Length(b)) => {
            let (a, b) = read.compare_lengths(a, b)?;
            a.partial_cmp(&b).ok_or(VmFault::Arithmetic)?
        }
        (Payload::Size(a), Payload::Size(b)) if a == b => Ordering::Equal,
        (Payload::Size(_) | Payload::Length(_), Payload::Size(_) | Payload::Length(_)) => {
            match (size_atom(a)?, size_atom(b)?) {
                (SizeAtom::Unbounded, _) => Ordering::Greater,
                (_, SizeAtom::Unbounded) => Ordering::Less,
                (SizeAtom::Fr(a), SizeAtom::Fr(b))
                | (SizeAtom::FlexFit(a), SizeAtom::FlexFit(b)) => {
                    a.partial_cmp(&b).ok_or(VmFault::Arithmetic)?
                }
                (SizeAtom::Length(a), SizeAtom::Length(b)) => {
                    let (a, b) = read.compare_lengths(a, b)?;
                    a.partial_cmp(&b).ok_or(VmFault::Arithmetic)?
                }
                _ => return Err(VmFault::Type),
            }
        }
        _ => number(a)?
            .partial_cmp(&number(b)?)
            .ok_or(VmFault::Arithmetic)?,
    };
    Ok(
        if (min && order == Ordering::Greater) || (!min && order == Ordering::Less) {
            b
        } else {
            a
        },
    )
}

fn calc<'a>(x: Operands<'_, 'a>, out: u16, op: CalcOperator) -> VmResult<Payload<'a>> {
    let mut args = [0; 3];
    for (i, arg) in args.iter_mut().take(op.arity()).enumerate() {
        let (index, slot) = x.register(i)?;
        slot.get()?;
        *arg = index;
    }
    let length = LengthValue::Calc(op, args);
    typed(
        x,
        out,
        if out == TY_SIZE_SPEC_ID {
            Payload::Size(SizeAtom::Length(length))
        } else {
            Payload::Length(length)
        },
    )
}

enum Task {
    Operand(Register),
    Apply(CalcOperator),
}

#[derive(Default)]
struct ProgramScratch {
    ops: smallvec::SmallVec<[CalcOp; 16]>,
    tasks: smallvec::SmallVec<[Task; 16]>,
}

thread_local! {
    static PROGRAM_SCRATCH: std::cell::Cell<ProgramScratch> = std::cell::Cell::default();
}

impl Read<'_, '_> {
    // Like split evaluation, lend both buffers to the consumer only for the
    // duration of this call. Reentrant evaluations get independent scratch.
    pub(super) fn with_program<T>(
        self,
        length: LengthValue,
        density: super::UnitScale,
        use_ops: impl FnOnce(&[CalcOp]) -> T,
    ) -> Option<T> {
        let mut scratch = PROGRAM_SCRATCH.take();
        let result = scratch
            .expand(self, length, density)
            .map(|()| use_ops(&scratch.ops));
        scratch.tasks.clear();
        scratch.ops.clear();
        PROGRAM_SCRATCH.set(scratch);
        result
    }
}

impl ProgramScratch {
    // Bound both work and traversal depth even when a DAG reuses a
    // subexpression exponentially many times.
    fn expand(
        &mut self,
        read: Read<'_, '_>,
        length: LengthValue,
        density: super::UnitScale,
    ) -> Option<()> {
        let ops = &mut self.ops;
        if let LengthValue::Stored(value) = length {
            ops.extend(CalcLengths::decode_program(value)?);
            return Some(());
        }
        let LengthValue::Calc(op, args) = length else {
            return None;
        };
        let Self { tasks, ops } = self;
        let expand =
            |tasks: &mut smallvec::SmallVec<[Task; 16]>, op: CalcOperator, args: [Register; 3]| {
                tasks.push(Task::Apply(op));
                tasks.extend(args[..op.arity()].iter().rev().copied().map(Task::Operand));
            };
        expand(tasks, op, args);
        while let Some(task) = tasks.pop() {
            match task {
                Task::Apply(op) => ops.push(CalcOp::Operator(op)),
                Task::Operand(index) => {
                    let slot = read.reg(index).ok()?;
                    match slot.get().ok()? {
                        Payload::Length(v) | Payload::Size(SizeAtom::Length(v)) => {
                            if let LengthValue::Calc(op, args) = v {
                                expand(tasks, op, args);
                            } else if let LengthValue::Stored(value) = v {
                                ops.extend(CalcLengths::decode_program(value)?);
                            } else {
                                for (i, term) in v.core_terms(density).enumerate() {
                                    ops.push(CalcOp::Length(term));
                                    if i > 0 {
                                        ops.push(CalcOp::Operator(CalcOperator::Add));
                                    }
                                }
                            }
                        }
                        _ => ops.push(CalcOp::Scalar(finite_f32(number(slot).ok()?).ok()?)),
                    }
                }
            }
            if ops.len() + tasks.len() > CalcLengths::MAX_OPS {
                return None;
            }
        }
        Some(())
    }
}

pub(super) fn clamp<'a>(x: Operands<'_, 'a>) -> VmResult<Payload<'a>> {
    x.scalar_flow()?;
    let (a, b) = (x.arg(0)?, x.arg(1)?);
    let out = join_clamp_types(a.ty.id, b.ty.id).ok_or(VmFault::Type)?;
    let (out, result) = if x.op.regs() == 7 {
        let max = x.arg(2)?;
        let out = join_clamp_types(out, max.ty.id).ok_or(VmFault::Type)?;
        if out == TY_SIZE_SPEC_ID {
            return size(x, 0);
        }
        if out == TY_LENGTH_ID
            && [a, b, max]
                .into_iter()
                .any(|slot| matches!(slot.value, Ok(Payload::Length(v)) if v.has_percent()))
        {
            return calc(x, out, CalcOperator::Clamp);
        }
        // A length selection can wait for layout metrics. Boolean comparisons
        // still need an answer in the VM and propagate MissingInput unchanged.
        let selected = pick(x.read, b, max, true).and_then(|value| pick(x.read, a, value, false));
        match selected {
            Err(VmFault::MissingInput) if out == TY_LENGTH_ID => {
                return calc(x, out, CalcOperator::Clamp);
            }
            result => (out, result?),
        }
    } else {
        x.shape(3, 0)?;
        let [_, _, mode] = x.op.operands;
        if !matches!(mode, ARITH_MIN | ARITH_MAX) {
            return Err(VmFault::Type);
        }
        if matches!(out, TY_LENGTH_ID | TY_SIZE_SPEC_ID)
            && let (SizeAtom::Length(left), SizeAtom::Length(right)) =
                (size_atom(a)?, size_atom(b)?)
        {
            let operator = if mode == ARITH_MIN {
                CalcOperator::Min
            } else {
                CalcOperator::Max
            };
            if left.has_percent() || right.has_percent() {
                return calc(x, out, operator);
            }
            match pick(x.read, a, b, mode == ARITH_MIN) {
                Err(VmFault::MissingInput) => return calc(x, out, operator),
                result => (out, result?),
            }
        } else {
            (out, pick(x.read, a, b, mode == ARITH_MIN)?)
        }
    };
    match (out, result.get()?) {
        (TY_NUMBER_ID, Payload::Int(int)) => floating(x, out, int as f64),
        (TY_SIZE_SPEC_ID, Payload::Length(value)) => {
            typed(x, out, Payload::Size(SizeAtom::Length(value)))
        }
        (_, payload) => typed(x, out, payload),
    }
}

fn interpolation<'a>(x: Operands<'_, 'a>, tuple: ValSlot<'a>, mode: u16) -> VmResult<Payload<'a>> {
    let tuple_len = if mode == ARITH_REMAP { 5 } else { 2 };
    if !x.read.scope.is_kind(tuple.ty.id, NominalTypeKind::Tuple)
        || x.read.collection_len(tuple)? != tuple_len
    {
        return Err(VmFault::Type);
    }
    let field = |ordinal| {
        let slot = x.read.field(tuple, ordinal)?;
        if is_nullable(slot.ty.id) {
            return Err(VmFault::Type);
        }
        Ok(slot)
    };
    match mode {
        ARITH_LERP => {
            x.shape(3, 0)?;
            lerp(x, field(0)?, field(1)?, number(x.arg(1)?)?)
        }
        ARITH_INVERSE_LERP => {
            x.shape(3, 0)?;
            floating(x, TY_NUMBER_ID, inverse(field(0)?, field(1)?, x.arg(1)?)?)
        }
        ARITH_REMAP => {
            x.shape(1, 2)?;
            lerp(
                x,
                field(3)?,
                field(4)?,
                inverse(field(1)?, field(2)?, field(0)?)?,
            )
        }
        _ => Err(VmFault::Type),
    }
}

fn lerp<'a>(x: Operands<'_, 'a>, a: ValSlot<'a>, b: ValSlot<'a>, t: f64) -> VmResult<Payload<'a>> {
    let blend = |a: f64, b: f64| a * (1.0 - t) + b * t;
    match (a.get()?, b.get()?) {
        (Payload::Length(a), Payload::Length(b)) => {
            if a.has_percent() || b.has_percent() {
                return Err(VmFault::Type);
            }
            let length = if let (LengthValue::Unit(ua, xa), LengthValue::Unit(ub, xb)) = (a, b)
                && ua == ub
            {
                LengthValue::Unit(ua, finite_f32(blend(f64::from(xa), f64::from(xb)))?)
            } else {
                let (a, b) = (a.lanes(), b.lanes());
                let values =
                    core::array::from_fn(|i| blend(f64::from(a[i]), f64::from(b[i])) as f32);
                LengthValue::normalize(values)?
            };
            typed(x, TY_LENGTH_ID, Payload::Length(length))
        }
        (Payload::Float(l), Payload::Float(r))
            if a.ty.id == b.ty.id && matches!(a.ty.id, TY_ANGLE_ID | TY_DURATION_ID) =>
        {
            floating(x, a.ty.id, blend(l, r))
        }
        _ => floating(x, TY_NUMBER_ID, blend(number(a)?, number(b)?)),
    }
}

fn inverse(a: ValSlot<'_>, b: ValSlot<'_>, v: ValSlot<'_>) -> VmResult<f64> {
    let (a, b, v) = match (a.get()?, b.get()?, v.get()?) {
        (Payload::Length(a), Payload::Length(b), Payload::Length(v)) => {
            let (a_val, b_val) = a.commensurable(b)?;
            (a_val, b_val, a.commensurable(v)?.1)
        }
        (Payload::Float(a_val), Payload::Float(b_val), Payload::Float(v_val))
            if a.ty.id == b.ty.id
                && b.ty.id == v.ty.id
                && matches!(a.ty.id, TY_ANGLE_ID | TY_DURATION_ID) =>
        {
            (a_val, b_val, v_val)
        }
        _ => (number(a)?, number(b)?, number(v)?),
    };
    finite(finite(v - a)? / finite(b - a)?)
}

pub(super) fn size_atom(value: ValSlot<'_>) -> VmResult<SizeAtom<LengthValue<'_>>> {
    match value.get()? {
        Payload::Length(value) => Ok(SizeAtom::Length(value)),
        Payload::Size(value) => Ok(value),
        _ => Err(VmFault::Type),
    }
}

pub(super) fn size<'a>(x: Operands<'_, 'a>, mode: u16) -> VmResult<Payload<'a>> {
    if x.op.regs() == 7 {
        x.exact(TY_SIZE_SPEC_ID)?;
        let [(min, min_slot), (pref, pref_slot), (max, max_slot)] =
            [x.register(0)?, x.register(1)?, x.register(2)?];
        if [min_slot, pref_slot, max_slot].into_iter().any(|slot| {
            is_nullable(slot.ty.id) || !matches!(slot.ty.id, TY_LENGTH_ID | TY_SIZE_SPEC_ID)
        }) {
            return Err(VmFault::Type);
        }
        min_slot.get()?;
        pref_slot.get()?;
        max_slot.get()?;
        return Ok(Payload::SizeClamp([min, pref, max]));
    }
    let (a_index, a) = x.register(0)?;
    if is_nullable(a.ty.id) {
        return Err(VmFault::Type);
    }
    let track = match mode {
        SIZE_FR | SIZE_FLEX_FIT => {
            x.shape(1, 2)?;
            x.exact(TY_SIZE_SPEC_ID)?;
            let value = weight(number(a)?)?;
            return Ok(Payload::Size(if mode == SIZE_FR {
                SizeAtom::Fr(value)
            } else {
                SizeAtom::FlexFit(value)
            }));
        }
        SIZE_FROM_LENGTH if a.ty.id == TY_LENGTH_ID => {
            x.shape(1, 2)?;
            x.exact(TY_SIZE_SPEC_ID)?;
            return Ok(Payload::Size(size_atom(a)?));
        }
        SIZE_TRACK_FR => {
            x.shape(1, 2)?;
            Track::Simple(SizeAtom::Fr(weight(number(a)?)?))
        }
        SIZE_FIT_CONTENT if a.ty.id == TY_LENGTH_ID => {
            x.shape(1, 2)?;
            Track::FitContent(a_index)
        }
        SIZE_MINMAX => {
            x.shape(3, 0)?;
            let (b_index, b) = x.register(1)?;
            if ![a, b]
                .into_iter()
                .all(|slot| matches!(slot.ty.id, TY_LENGTH_ID | TY_TRACK_SIZE_ID))
            {
                return Err(VmFault::Type);
            }
            Track::MinMax([a_index, b_index])
        }
        SIZE_AUTO_FILL | SIZE_AUTO_FIT if a.ty.id == TY_TRACK_SIZE_ID => {
            x.shape(1, 2)?;
            let count = if mode == SIZE_AUTO_FILL {
                RepetitionCount::AutoFill
            } else {
                RepetitionCount::AutoFit
            };
            Track::Repeat {
                count,
                track: a_index,
            }
        }
        SIZE_REPEAT => {
            x.shape(3, 0)?;
            let (track, b) = x.register(1)?;
            if b.ty.id != TY_TRACK_SIZE_ID {
                return Err(VmFault::Type);
            }
            let count = match a.get()? {
                Payload::Int(value) => u8::try_from(value),
                Payload::Uint(value) => u8::try_from(value),
                _ => return Err(VmFault::Type),
            }
            .map_err(|_| VmFault::Bounds)?;
            Track::Repeat {
                count: RepetitionCount::Count(u16::from(count)),
                track,
            }
        }
        _ => return Err(VmFault::Type),
    };
    x.exact(TY_TRACK_SIZE_ID)?;
    track.project(x.read)?;
    Ok(Payload::Track(track))
}

pub(super) fn color<'a>(x: Operands<'_, 'a>) -> VmResult<Payload<'a>> {
    x.scalar_flow()?;
    if x.out.id != TY_COLOR_ID {
        return Err(VmFault::Type);
    }
    let mode = x.op.operands[2];
    let a = x.arg(0)?;
    let premultiplied = |slot: ValSlot<'a>| match slot.get()? {
        Payload::Color(color) if slot.ty.id == TY_COLOR_ID => {
            Ok(color.premultiplied().map(f64::from))
        }
        _ => Err(VmFault::Type),
    };
    let lanes = match x.op.regs() {
        7 if a.ty.id == TY_COLOR_ID => {
            let t = number(x.arg(2)?)?.clamp(0.0, 1.0);
            let mut rgba = premultiplied(a)?;
            for (a, b) in rgba.iter_mut().zip(premultiplied(x.arg(1)?)?) {
                *a += (b - *a) * t;
            }
            rgba
        }
        7 => {
            let l = number(a)?;
            let chroma = number(x.arg(1)?)?;
            let hue = angular_number(x.arg(2)?)?;
            let [r, g, b] = oklab_to_linear_srgb([l, chroma * hue.cos(), chroma * hue.sin()]);
            [
                finite(r)?.max(0.0),
                finite(g)?.max(0.0),
                finite(b)?.max(0.0),
                1.0,
            ]
        }
        3 if mode == COLOR_WITH_ALPHA => {
            let [r, g, b, old] = match a.get()? {
                Payload::Color(color) if a.ty.id == TY_COLOR_ID => color.premultiplied(),
                _ => return Err(VmFault::Type),
            };
            let alpha = number(x.arg(1)?)?.clamp(0.0, 1.0) as f32;
            let lanes = if old > 0.0 {
                let unpremul = |c: f32| if old == 1.0 { c } else { c / old };
                [
                    unpremul(r) * alpha,
                    unpremul(g) * alpha,
                    unpremul(b) * alpha,
                    alpha,
                ]
            } else {
                [0.0, 0.0, 0.0, alpha]
            };
            return x.read.scope.rgba(lanes);
        }
        regs @ (1 | 3) if matches!(mode, COLOR_LINEAR_RGBA | COLOR_SRGBA) => {
            if regs == 1 {
                x.shape(1, 2)?;
            }
            let channel = |i| number(x.read.field(a, i)?);
            if !x.read.scope.is_kind(a.ty.id, NominalTypeKind::Tuple)
                || x.read.collection_len(a)? != if regs == 3 { 3 } else { 4 }
            {
                return Err(VmFault::Type);
            }
            let alpha = if regs == 3 {
                number(x.arg(1)?)?
            } else {
                channel(3)?
            }
            .clamp(0.0, 1.0) as f32;
            let encode = |v: f64| {
                let v = (v as f32).max(0.0);
                if mode == COLOR_LINEAR_RGBA {
                    return v * alpha;
                }
                let v = v.min(1.0);
                let linear = if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                };
                linear * alpha
            };
            let lanes = [
                encode(channel(0)?),
                encode(channel(1)?),
                encode(channel(2)?),
                alpha,
            ];
            return x.read.scope.rgba(lanes);
        }
        _ => return Err(VmFault::Type),
    };
    x.read.scope.rgba(lanes.map(|value| value as f32))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::runtime) enum GradientKind {
    Linear,
    Radial,
    Conic,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(in crate::runtime) struct GradientValue {
    pub(in crate::runtime) kind: GradientKind,
    pub(in crate::runtime) angle: f32,
    pub(in crate::runtime) center: [f32; 2],
    stops: [GradientStop; MAX_STOPS],
    count: usize,
}

impl GradientValue {
    pub(in crate::runtime) fn stops(&self) -> &[GradientStop] {
        self.stops.get(..self.count).unwrap_or_default()
    }

    pub(super) fn new(
        kind: GradientKind,
        angle: f32,
        center: [f32; 2],
        stops: impl IntoIterator<Item = GradientStop>,
    ) -> VmResult<Self> {
        let mut value = Self {
            kind,
            angle,
            center,
            stops: [GradientStop {
                color: Color::TRANSPARENT,
                offset: 0.0,
            }; MAX_STOPS],
            count: 0,
        };
        for stop in stops {
            *value.stops.get_mut(value.count).ok_or(VmFault::Bounds)? = stop;
            value.count += 1;
        }
        Ok(value)
    }

    pub(super) fn check(self, scope: Scope<'_>) -> VmResult<Self> {
        if !(2..=MAX_STOPS).contains(&self.count)
            || !self.angle.is_finite()
            || !self.center.into_iter().all(|v| (0.0..=1.0).contains(&v))
        {
            return Err(VmFault::Bounds);
        }
        let mut value = self;
        let mut previous = 0.0;
        for stop in value.stops.get_mut(..value.count).ok_or(VmFault::Bounds)? {
            if !(previous..=1.0).contains(&stop.offset) {
                return Err(VmFault::Bounds);
            }
            previous = stop.offset;
            let Payload::Color(color) = scope.input_color(stop.color)? else {
                return Err(VmFault::Type);
            };
            stop.color = color.straight();
        }
        Ok(value)
    }
}

#[derive(Clone, Copy)]
pub(super) enum Gradient<'a> {
    Built {
        kind: GradientKind,
        angle: f32,
        center: [f32; 2],
        stops: Register,
    },
    Stored(&'a fret_core::value::UiValue),
}

impl Gradient<'_> {
    pub(super) fn project(self, read: Read<'_, '_>) -> VmResult<GradientValue> {
        let Self::Built {
            kind,
            angle,
            center,
            stops,
        } = self
        else {
            return match self {
                Self::Stored(value) => super::stored::decode_gradient(value, read.scope),
                _ => Err(VmFault::Type),
            };
        };
        let stops = read.reg(stops)?;
        let len = read.collection_len(stops)?;
        if !(2..=MAX_STOPS).contains(&len) {
            return Err(VmFault::Bounds);
        }
        let mut values = [GradientStop {
            color: Color::TRANSPARENT,
            offset: 0.0,
        }; MAX_STOPS];
        for (index, stop) in values.iter_mut().take(len).enumerate() {
            let tuple = read.field(stops, index)?;
            if !read.scope.is_kind(tuple.ty.id, NominalTypeKind::Tuple)
                || read.collection_len(tuple)? != 2
            {
                return Err(VmFault::Type);
            }
            let (a, b) = (read.field(tuple, 0)?, read.field(tuple, 1)?);
            match (a.ty.id, a.get()?, b.ty.id, b.get()?) {
                (TY_COLOR_ID, Payload::Color(color), TY_RATIO_ID, Payload::Float(offset)) => {
                    *stop = GradientStop {
                        color: color.straight(),
                        offset: finite_f32(offset)?,
                    };
                }
                _ => return Err(VmFault::Type),
            }
        }
        GradientValue::new(kind, angle, center, values.into_iter().take(len))?.check(read.scope)
    }
}

pub(super) fn gradient<'a>(x: Operands<'_, 'a>) -> VmResult<Payload<'a>> {
    x.exact(TY_GRADIENT_ID)?;
    if x.registers
        .into_iter()
        .flatten()
        .any(|(_, slot)| is_nullable(slot.ty.id))
    {
        return Err(VmFault::Type);
    }
    let mode = x.op.operands[2];
    let (a_index, a) = x.register(0)?;
    let angle = |slot: ValSlot<'a>| match (slot.ty.id, slot.get()?) {
        (TY_ANGLE_ID, Payload::Float(angle)) => finite_f32(angle),
        _ => Err(VmFault::Type),
    };
    let center = |slot: ValSlot<'a>| {
        if !x.read.scope.is_kind(slot.ty.id, NominalTypeKind::Tuple)
            || x.read.collection_len(slot)? != 2
        {
            return Err(VmFault::Type);
        }
        let ratio = |i| match x.read.field(slot, i)? {
            ValSlot {
                ty,
                value: Ok(Payload::Float(v)),
            } if ty.id == TY_RATIO_ID => finite_f32(v),
            _ => Err(VmFault::Type),
        };
        Ok([ratio(0)?, ratio(1)?])
    };
    let default_center = [0.5, 0.5];
    let (kind, index, stops, angle, center) = match (x.op.regs(), mode) {
        (3, GRADIENT_LINEAR) => {
            let (index, list) = x.register(1)?;
            (GradientKind::Linear, index, list, angle(a)?, default_center)
        }
        (1, GRADIENT_RADIAL | GRADIENT_CONIC) => {
            x.shape(1, 2)?;
            (
                if mode == GRADIENT_RADIAL {
                    GradientKind::Radial
                } else {
                    GradientKind::Conic
                },
                a_index,
                a,
                0.0,
                default_center,
            )
        }
        (3, GRADIENT_RADIAL) => (GradientKind::Radial, a_index, a, 0.0, center(x.arg(1)?)?),
        (3, GRADIENT_CONIC) => {
            let b = x.arg(1)?;
            let (angle, center) = if b.ty.id == TY_ANGLE_ID {
                (angle(b)?, default_center)
            } else {
                (0.0, center(b)?)
            };
            (GradientKind::Conic, a_index, a, angle, center)
        }
        (7, _) => (
            GradientKind::Conic,
            a_index,
            a,
            angle(x.arg(1)?)?,
            center(x.arg(2)?)?,
        ),
        _ => return Err(VmFault::Type),
    };
    if !x.read.scope.is_kind(stops.ty.id, NominalTypeKind::List) {
        return Err(VmFault::Type);
    }
    let gradient = Gradient::Built {
        kind,
        angle,
        center,
        stops: index,
    };
    gradient.project(x.read)?;
    Ok(Payload::Gradient(gradient))
}

#[cfg(test)]
mod size_contract {
    use super::*;

    #[test]
    fn only_legal_operand_triples_reach_axis_projection() {
        use SizeAtom::*;
        let px = Length(LengthValue::Unit(LengthUnit::Px, 12.));
        let atoms = [
            px,
            Auto,
            Fit,
            Fr(1.),
            Fr(2.),
            FlexFit(1.),
            SplitLead,
            SizeAtom::Unbounded,
        ];
        for min in atoms {
            assert_eq!(SizeValue::try_from(min).is_ok(), min != SizeAtom::Unbounded);
            for preferred in atoms {
                for max in atoms {
                    let valid = min == px
                        && (matches!(preferred, Length(_) | Fit | Fr(_))
                            && matches!(max, Length(_) | Limit(()))
                            || preferred == Fit && max == Fr(1.));
                    assert_eq!(
                        SizeValue::try_from([min, preferred, max]).is_ok(),
                        valid,
                        "{min:?} {preferred:?} {max:?}"
                    );
                }
            }
        }
    }
}
