//! Retained layout axis slots. Only compound values occupy the shared pool.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use slotmap::Key;

use crate::NodeId;
use crate::runtime::{AxisSizing, AxisSizingColumns, CompactAxisSizing, finite_non_negative};
use crate::tree::release_column;

use super::{Length, cache::Pool, solve::style::SolverStyle};

#[derive(Debug, Default)]
pub(crate) struct SizingSlots {
    pub(crate) virtual_offsets: slotmap::SparseSecondaryMap<NodeId, [f32; 2]>,
    columns: AxisSizingColumns,
    compound: Pool<AxisSlot>,
}

const EMPTY: u8 = u8::MAX;
const RUST_PX: u8 = 13;
const RUST_PERCENT: u8 = 14;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct AxisSlot {
    sizing: Option<AxisSizing>,
    lengths: [Length; 3],
}

impl AxisSlot {
    fn sized(sizing: AxisSizing) -> Self {
        Self {
            sizing: Some(sizing),
            ..Self::default()
        }
    }

    fn preferred(length: Length) -> Self {
        Self {
            lengths: [length, Length::Auto, Length::Auto],
            ..Self::default()
        }
    }
}

impl SizingSlots {
    pub(crate) fn get(&self, id: NodeId) -> [Option<AxisSizing>; 2] {
        self.read(id).map(|slot| slot.sizing)
    }

    pub(crate) fn rust_lengths(&self, id: NodeId) -> [[Length; 3]; 2] {
        self.read(id).map(|slot| slot.lengths)
    }

    pub(crate) fn hash_axes(&self, id: NodeId, hasher: &mut impl std::hash::Hasher) {
        use std::hash::Hash;
        if let Some((tags, values)) = self.columns.get(id.data().as_ffi() as u32) {
            tags.hash(hasher);
            for (tag, value) in tags.into_iter().zip(values) {
                if tag != CompactAxisSizing::TAG_POOL {
                    value.hash(hasher);
                }
            }
        }
    }

    pub(crate) fn same_axes(&self, a: NodeId, b: NodeId) -> bool {
        let raw = |id: NodeId| self.columns.get(id.data().as_ffi() as u32);
        raw(a) == raw(b) || self.read(a) == self.read(b)
    }

    fn read(&self, id: NodeId) -> [AxisSlot; 2] {
        let Some((tags, payloads)) = self.columns.get(id.data().as_ffi() as u32) else {
            return [AxisSlot::default(); 2];
        };
        use CompactAxisSizing as Tag;
        std::array::from_fn(|axis| {
            let payload = payloads[axis];
            let value = f32::from_bits(payload);
            AxisSlot::sized(match tags[axis] {
                Tag::TAG_AUTO => AxisSizing::Auto,
                Tag::TAG_FIT => AxisSizing::Fit,
                Tag::TAG_SPLIT_LEAD => AxisSizing::SplitLead,
                Tag::TAG_PX => AxisSizing::Length(Length::Px(value)),
                Tag::TAG_PERCENT => AxisSizing::Length(Length::Percent(value)),
                Tag::TAG_FR => AxisSizing::Fr(value),
                Tag::TAG_FLEX_FIT => AxisSizing::FlexFit(value),
                Tag::TAG_POOL => return self.compound.get(payload).copied().unwrap_or_default(),
                RUST_PX => return AxisSlot::preferred(Length::Px(value)),
                RUST_PERCENT => return AxisSlot::preferred(Length::Percent(value)),
                _ => return AxisSlot::default(),
            })
        })
    }

    pub(crate) fn set(
        &mut self,
        id: NodeId,
        sizing: [Option<AxisSizing>; 2],
        lengths: [[Length; 3]; 2],
    ) -> bool {
        let index = id.data().as_ffi() as u32;
        use CompactAxisSizing as Tag;
        let old = self.read(id);
        let (mut tags, mut payloads) = self.columns.get(index).unwrap_or(([EMPTY; 2], [0; 2]));
        let mut changed = false;
        for (axis, (sizing, lengths)) in sizing.into_iter().zip(lengths).enumerate() {
            let next = AxisSlot {
                sizing: sizing.map(sanitize),
                lengths,
            };
            if old[axis] == next {
                continue;
            }
            changed = true;
            let (tag, value) = match (next.sizing, lengths) {
                (None, [Length::Auto, Length::Auto, Length::Auto]) => (EMPTY, 0.0),
                (None, [Length::Px(px), Length::Auto, Length::Auto]) => (RUST_PX, px),
                (None, [Length::Percent(percent), Length::Auto, Length::Auto]) => {
                    (RUST_PERCENT, percent)
                }
                (Some(AxisSizing::Auto), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_AUTO, 0.0)
                }
                (Some(AxisSizing::Fit), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_FIT, 0.0)
                }
                (Some(AxisSizing::SplitLead), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_SPLIT_LEAD, 0.0)
                }
                (
                    Some(AxisSizing::Length(Length::Px(px))),
                    [Length::Auto, Length::Auto, Length::Auto],
                ) => (Tag::TAG_PX, px),
                (
                    Some(AxisSizing::Length(Length::Percent(value))),
                    [Length::Auto, Length::Auto, Length::Auto],
                ) => (Tag::TAG_PERCENT, value),
                (Some(AxisSizing::Fr(value)), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_FR, value)
                }
                (Some(AxisSizing::FlexFit(value)), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_FLEX_FIT, value)
                }
                _ => {
                    if tags[axis] == Tag::TAG_POOL {
                        *self.compound.get_mut(payloads[axis]) = next;
                    } else {
                        tags[axis] = Tag::TAG_POOL;
                        payloads[axis] = self.compound.insert(next);
                    }
                    continue;
                }
            };
            if tags[axis] == Tag::TAG_POOL {
                self.compound.remove(payloads[axis]);
            }
            (tags[axis], payloads[axis]) = (tag, value.to_bits());
        }
        if changed {
            self.columns.set_retained(index, tags, payloads);
        }
        changed
    }

    pub(crate) fn release_heap_columns(
        self,
        record: &mut dyn FnMut(&'static str, &mut dyn FnMut()),
    ) {
        release_column(record, "styles.axis_slots", self.columns);
        release_column(record, "styles.axis_clamps", self.compound);
        release_column(record, "styles.virtual_offsets", self.virtual_offsets);
    }
}

pub(super) fn sanitize(sizing: AxisSizing) -> AxisSizing {
    use AxisSizing::*;
    let length = |value: super::Length| {
        if value.is_finite() {
            value
        } else {
            super::Length::Px(0.0)
        }
    };
    // An unbounded upper limit projects to an absent solver maximum, never zero.
    let upper = |max| match max {
        super::Length::Px(f32::INFINITY) => None,
        other => Some(length(other)),
    };
    match sizing {
        Length(super::Length::Percent(p)) => Length(super::Length::Percent(finite_non_negative(p))),
        Length(value) => Length(length(value)),
        Fr(weight) => Fr(finite_non_negative(weight)),
        FlexFit(weight) => FlexFit(finite_non_negative(weight)),
        Clamp { min, value, max } => Clamp {
            min: length(min),
            value: length(value),
            max: upper(max).unwrap_or(super::Length::Auto),
        },
        ClampFr { min, fr, max } => ClampFr {
            min: length(min),
            fr: finite_non_negative(fr),
            max: max.and_then(upper),
        },
        BoundedFit { min, max } => BoundedFit {
            min: length(min),
            max: max.and_then(upper),
        },
        ShrinkableFit { min } => ShrinkableFit { min: length(min) },
        Auto | Fit | SplitLead => sizing,
    }
}

use crate::{
    Direction,
    runtime::{ContainerTopology, LayoutAxis},
};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct ParentPlacement {
    pub(super) topology: Option<ContainerTopology>,
    pub(super) main_axis: Option<LayoutAxis>,
    pub(super) stretch: [bool; 2],
    pub(super) direction: Direction,
}

impl ParentPlacement {
    pub(super) const fn is_cell(self) -> bool {
        matches!(
            self.topology,
            Some(ContainerTopology::Stack | ContainerTopology::Frame)
        )
    }
}

// Leave headroom for sums across the largest track list and for products of two
// projected values, including percent lengths and aspect ratios.
pub(super) const LIMIT: f32 = 1.0e12;

pub(super) fn solver_length(value: f32, non_negative: bool) -> f32 {
    let min = if non_negative { 0.0 } else { -LIMIT };
    crate::runtime::finite_or_zero(value).clamp(min, LIMIT)
}

use crate::runtime::{AspectRatioSizing, AxisSizingProvenance, resolve_definite_border_box};
use taffy::style::CalcHandle;
use taffy::tree::ScrollableOverflow;
use taffy::{
    AvailableSpace, CoreStyle, LayoutInput, LayoutOutput, MaybeResolve, ResolveOrZero, Size,
};

pub(super) fn sanitize_input(input: &mut LayoutInput) {
    let dim = |n: f32| solver_length(n, true);
    let optional = |n: Option<f32>| n.filter(|n| n.is_finite()).map(dim);
    input.known_dimensions = input.known_dimensions.map(optional);
    input.parent_size = input.parent_size.map(optional);
    input.available_space = input.available_space.map(|space| match space {
        AvailableSpace::Definite(value) if value.is_finite() => {
            AvailableSpace::Definite(dim(value))
        }
        AvailableSpace::Definite(_) => AvailableSpace::MaxContent,
        space => space,
    });
}

pub(super) fn sanitize_overflow(overflow: ScrollableOverflow) -> ScrollableOverflow {
    let rect = overflow.rect();
    if [rect.left, rect.top, rect.right, rect.bottom]
        .into_iter()
        .all(f32::is_finite)
    {
        overflow
    } else {
        ScrollableOverflow::new(
            rect.map(|edge| solver_length(edge, false)),
            overflow.is_reversed(),
        )
    }
}

pub(super) fn sanitize_output(output: &mut LayoutOutput) {
    output.size = output.size.map(|value| solver_length(value, true));
    output.scrollable_overflow_rect = sanitize_overflow(output.scrollable_overflow_rect);
    output.baselines.first = output.baselines.first.filter(|value| value.is_finite());
    output.baselines.last = output.baselines.last.filter(|value| value.is_finite());
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct ResolvedAxisConstraint {
    pub(super) preferred: Option<f32>,
    min: f32,
    max: Option<f32>,
    pub(super) padding: f32,
    pub(super) border: f32,
}

impl ResolvedAxisConstraint {
    pub(super) fn new(
        preferred: Option<f32>,
        min: Option<f32>,
        max: Option<f32>,
        padding: f32,
        border: f32,
    ) -> Self {
        let bounded = |n: f32| solver_length(n, true);
        Self {
            preferred: preferred.filter(|n| n.is_finite()),
            min: min.map_or(0., bounded),
            max: max.filter(|n| n.is_finite()).map(bounded),
            padding: bounded(padding),
            border: bounded(border),
        }
    }

    fn insets(self) -> f32 {
        self.padding + self.border
    }

    fn dimension(self, known: Option<f32>, available: Option<f32>) -> Option<f32> {
        let known = known.filter(|n| n.is_finite());
        let available = available.filter(|n| n.is_finite());
        if known.or(self.preferred).or(available).is_none()
            && self.max.is_none_or(|max| max > self.min)
        {
            return None;
        }
        Some(resolve_definite_border_box(
            known,
            self.preferred,
            available.unwrap_or(f32::INFINITY),
            self.min,
            self.max.unwrap_or(f32::INFINITY),
        ))
    }

    pub(super) fn resolve(self, known: Option<f32>, available: Option<f32>) -> Option<f32> {
        self.dimension(known, available)
            .map(|n| solver_length(n.max(self.insets()), true))
    }

    // MaxContent ignores max_size. Incoming space already excludes margins.
    pub(super) fn clamp_available(self, space: AvailableSpace) -> AvailableSpace {
        match (space, self.max) {
            (AvailableSpace::MaxContent, Some(max)) => AvailableSpace::Definite(max.max(self.min)),
            _ => space,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct BorderBoxConstraints {
    pub(super) axes: [ResolvedAxisConstraint; 2],
}

impl BorderBoxConstraints {
    pub(super) fn resolve(
        style: &SolverStyle,
        input: LayoutInput,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> Self {
        style
            .proofs
            .constraints
            .unwrap_or_else(|| Self::derive(style, input.parent_size, calc))
    }

    pub(super) fn derive(
        style: &SolverStyle,
        parent_size: Size<Option<f32>>,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> Self {
        let array = |value: Size<Option<f32>>| [value.width, value.height];
        let preferred = array(style.size().maybe_resolve(parent_size, &calc));
        let min = array(style.min_size().maybe_resolve(parent_size, &calc));
        let max = array(style.max_size().maybe_resolve(parent_size, &calc));
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, &calc)
            .sum_axes();
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, &calc)
            .sum_axes();
        Self {
            axes: std::array::from_fn(|axis| {
                ResolvedAxisConstraint::new(
                    preferred[axis],
                    min[axis],
                    max[axis],
                    [padding.width, padding.height][axis],
                    [border.width, border.height][axis],
                )
            }),
        }
    }

    /// Lock the external border box and clamp the derived axis independently.
    pub(super) fn lock_aspect_ratio(
        &self,
        ratio: f32,
        sources: &mut [AxisSizingProvenance; 2],
        input: &mut LayoutInput,
    ) {
        let known = input.known_dimensions;
        let mut dimensions = [known.width, known.height];
        let available = [input.available_space.width, input.available_space.height]
            .map(AvailableSpace::into_option);
        for (axis, external_axis) in [LayoutAxis::X, LayoutAxis::Y].into_iter().enumerate() {
            let other = 1 - axis;
            let external = self.axes[axis];
            let target = self.axes[other];
            let sizing = AspectRatioSizing {
                ratio: Some(ratio),
                external_axis,
                pending_flex_main_fraction: sources[axis] == AxisSizingProvenance::PendingFraction,
                preferred_external: external.preferred,
                min_external: external.min,
                max_external: external.max.unwrap_or(f32::INFINITY),
                padding_border_external: external.insets(),
                padding_border_auto: target.insets(),
            };
            if sizing.derive(*sources, available, &mut dimensions) {
                dimensions[other] = dimensions[other].map(|px| {
                    px.min(target.max.unwrap_or(f32::INFINITY))
                        .max(target.min)
                        .max(target.insets())
                });
                [input.known_dimensions.width, input.known_dimensions.height] =
                    dimensions.map(|value| value.map(|value| solver_length(value, true)));
                input.known_dimensions_are_definite = Size {
                    width: true,
                    height: true,
                };
                sources[other] = AxisSizingProvenance::RatioDerived;
                return;
            }
        }
    }
}

#[cfg(test)]
mod axis_tests {
    use super::{AvailableSpace, Length, ResolvedAxisConstraint};

    #[test]
    fn unresolved_lengths_stay_intrinsic_until_space_or_bounds_determine_them() {
        assert_eq!(Length::Percent(25.).resolve_px_or_percent(120.), Some(30.));
        assert_eq!(Length::Px(-4.).resolve_px_or_percent(f32::NAN), Some(-4.));
        assert_eq!(Length::Px(f32::INFINITY).resolve_px_or_percent(80.), None);
        for value in [
            Length::Auto,
            Length::MinContent,
            Length::MaxContent,
            Length::Percent(50.),
        ] {
            assert_eq!(value.resolve_px_or_percent(f32::NAN), None);
        }
        let axis = ResolvedAxisConstraint {
            min: 20.,
            padding: 30.,
            ..Default::default()
        };
        assert_eq!(axis.resolve(None, None), None);
        assert_eq!(axis.resolve(Some(f32::NAN), Some(f32::INFINITY)), None);
        assert_eq!(axis.resolve(None, Some(12.)), Some(30.));
        let crossed = ResolvedAxisConstraint {
            min: 60.,
            max: Some(40.),
            ..axis
        };
        assert_eq!(crossed.resolve(None, None), Some(60.));
        assert_eq!(crossed.resolve(Some(f32::NAN), Some(75.)), Some(60.));
        assert_eq!(crossed.resolve(Some(48.), Some(75.)), Some(48.));
        assert_eq!(
            crossed.clamp_available(AvailableSpace::MaxContent),
            AvailableSpace::Definite(60.)
        );
        for space in [AvailableSpace::MinContent, AvailableSpace::Definite(5.)] {
            assert_eq!(crossed.clamp_available(space), space);
        }
    }

    #[test]
    fn axis_constructor_sanitizes_bounds_and_insets_before_resolution() {
        for invalid in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let axis = ResolvedAxisConstraint::new(
                Some(invalid),
                Some(invalid),
                Some(invalid),
                invalid,
                invalid,
            );
            assert_eq!((axis.preferred, axis.min, axis.max), (None, 0., None));
            assert_eq!((axis.padding, axis.border), (0., 0.));
            assert_eq!(axis.resolve(None, Some(42.)), Some(42.));
        }
        let axis = ResolvedAxisConstraint::new(Some(-5.), Some(-4.), Some(-3.), -2., -1.);
        assert_eq!(
            (axis.min, axis.max, axis.padding, axis.border),
            (0., Some(0.), 0., 0.)
        );
        assert_eq!(axis.resolve(None, None), Some(0.));
    }

    #[test]
    fn context_dependent_lengths_require_their_own_resolver() -> Result<(), &'static str> {
        assert_eq!(
            Length::Percent(0.).resolve_px_or_percent(f32::INFINITY),
            None
        );
        let calc = crate::NodeStyle::default()
            .calc_length("calc(5% + 5px)")
            .ok_or("expected a valid mixed-unit expression")?;
        assert!(matches!(calc, Length::Calc(_)));
        for value in [Length::Vw(25.), Length::Rem(2.), calc] {
            assert_eq!(value.resolve_px_or_percent(120.), None);
        }
        Ok(())
    }

    #[test]
    fn ratio_replaces_probes_only_after_allocation_in_every_space() {
        use super::{AxisSizingProvenance::*, BorderBoxConstraints, LayoutInput, Size};
        let constraints = BorderBoxConstraints {
            axes: [ResolvedAxisConstraint::default(); 2],
        };
        for space in [
            AvailableSpace::MinContent,
            AvailableSpace::MaxContent,
            AvailableSpace::Definite(900.),
        ] {
            for (source, expected) in [
                (PendingFraction, 56.),
                (IntrinsicOrProbe { auto: true }, 56.),
                (RatioDerived, 56.),
                (ExplicitAuthored, 200.),
                (ResolvedAllocation { implicit: false }, 200.),
                (ResolvedAllocation { implicit: true }, 200.),
            ] {
                let mut input = LayoutInput {
                    available_space: Size {
                        width: space,
                        height: space,
                    },
                    known_dimensions: Size {
                        width: Some(300.),
                        height: Some(56.),
                    },
                    ..LayoutInput::HIDDEN
                };
                let mut sources = [source, IntrinsicOrProbe { auto: true }];
                constraints.lock_aspect_ratio(1.5, &mut sources, &mut input);
                assert_eq!(input.known_dimensions.width, Some(300.));
                assert_eq!(input.known_dimensions.height, Some(expected));
                assert_eq!(sources[1] == RatioDerived, expected == 200.);
            }
        }
    }

    #[test]
    fn external_padding_is_always_a_border_box_floor() {
        let axis = ResolvedAxisConstraint::new(Some(20.), Some(25.), None, 36., 4.);
        assert_eq!(axis.resolve(None, None), Some(40.));
        assert_eq!(axis.resolve(Some(40.), None), Some(40.));
        assert_eq!(axis.resolve(Some(42.), None), Some(42.));
    }
}
