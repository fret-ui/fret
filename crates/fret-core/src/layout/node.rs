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
const FILL: u8 = 11;
const FIXED_PX: u8 = 12;

impl SizingSlots {
    pub(crate) fn get(&self, id: NodeId) -> [Option<AxisSizing>; 2] {
        self.read(id).map(|slot| slot.sizing)
    }

    pub(crate) fn rust_lengths(&self, id: NodeId) -> [[Length; 3]; 2] {
        self.read(id).map(|slot| slot.lengths)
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
                Tag::TAG_PERCENT => AxisSizing::Percent(value),
                Tag::TAG_FR => AxisSizing::Fr(value),
                Tag::TAG_FLEX_FIT => AxisSizing::FlexFit(value),
                Tag::TAG_POOL => return self.compound.get(payload).copied().unwrap_or_default(),
                FILL => AxisSizing::Fill,
                FIXED_PX => AxisSizing::Fixed(Length::Px(value)),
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
                (Some(AxisSizing::Fill), [Length::Auto, Length::Auto, Length::Auto]) => (FILL, 0.0),
                (Some(AxisSizing::SplitLead), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_SPLIT_LEAD, 0.0)
                }
                (
                    Some(AxisSizing::Length(Length::Px(px))),
                    [Length::Auto, Length::Auto, Length::Auto],
                ) => (Tag::TAG_PX, px),
                (
                    Some(AxisSizing::Fixed(Length::Px(px))),
                    [Length::Auto, Length::Auto, Length::Auto],
                ) => (FIXED_PX, px),
                (Some(AxisSizing::Percent(value)), [Length::Auto, Length::Auto, Length::Auto]) => {
                    (Tag::TAG_PERCENT, value)
                }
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
    match sizing {
        Fixed(value) => Fixed(length(value)),
        Length(value) => Length(length(value)),
        Calc(value) => Calc(length(value)),
        Percent(value) => Percent(finite_non_negative(value)),
        Fr(weight) => Fr(finite_non_negative(weight)),
        FlexFit(weight) => FlexFit(finite_non_negative(weight)),
        Clamp { min, value, max } => Clamp {
            min: length(min),
            value: length(value),
            max: length(max),
        },
        ClampLength { min, pref, max } => ClampLength {
            min: length(min),
            pref: length(pref),
            max: length(max),
        },
        ClampFr { min, fr, max } => ClampFr {
            min: length(min),
            fr: finite_non_negative(fr),
            max: max.map(length),
        },
        BoundedFit { min, max } => BoundedFit {
            min: length(min),
            max: max.map(length),
        },
        ShrinkableFit { min } => ShrinkableFit { min: length(min) },
        Auto | Fit | Fill | SplitLead => sizing,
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

use crate::runtime::{
    AspectRatioSizing, derive_aspect_ratio_known_dimensions, resolve_definite_border_box,
};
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

pub(super) struct BorderBoxConstraints {
    pub(super) preferred: [Option<f32>; 2],
    pub(super) min: [f32; 2],
    pub(super) max: [Option<f32>; 2],
    pub(super) padding: [f32; 2],
    pub(super) border: [f32; 2],
}

impl BorderBoxConstraints {
    pub(super) fn resolve(
        style: &SolverStyle,
        input: LayoutInput,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> Self {
        let array = |value: Size<Option<f32>>| {
            [value.width, value.height].map(|dim| dim.filter(|value| value.is_finite()))
        };
        let preferred = array(style.size().maybe_resolve(input.parent_size, &calc));
        let min = array(style.min_size().maybe_resolve(input.parent_size, &calc));
        let max = array(style.max_size().maybe_resolve(input.parent_size, &calc));
        let padding = style
            .padding()
            .resolve_or_zero(input.parent_size.width, &calc)
            .sum_axes();
        let border = style
            .border()
            .resolve_or_zero(input.parent_size.width, &calc)
            .sum_axes();
        Self {
            preferred,
            min: min.map(|value| value.map_or(0.0, |value| solver_length(value, true))),
            max: max.map(|value| value.map(|value| solver_length(value, true))),
            padding: [padding.width, padding.height].map(|value| solver_length(value, true)),
            border: [border.width, border.height].map(|value| solver_length(value, true)),
        }
    }

    pub(super) fn dimension(
        &self,
        axis: usize,
        known: Option<f32>,
        available: Option<f32>,
    ) -> Option<f32> {
        self.resolve_dimension(axis, known, available, true)
    }

    pub(super) fn query_dimension(
        &self,
        axis: usize,
        known: Option<f32>,
        available: Option<f32>,
    ) -> Option<f32> {
        let mut effective_known = known;
        if let (Some(k), Some(_)) = (known, self.preferred[axis]) {
            let unfloored = self.resolve_dimension(axis, None, available, false)?;
            let pb = self.padding[axis] + self.border[axis];
            if pb > unfloored && (k - pb).abs() <= 0.01 {
                effective_known = None;
            }
        }
        self.resolve_dimension(axis, effective_known, available, false)
    }

    fn resolve_dimension(
        &self,
        axis: usize,
        known: Option<f32>,
        available: Option<f32>,
        floor_to_padding_border: bool,
    ) -> Option<f32> {
        let preferred = self.preferred[axis];
        if known.or(preferred).or(available).is_none()
            && self.max[axis].is_none_or(|max| max > self.min[axis])
        {
            return None;
        }
        let resolved = resolve_definite_border_box(
            known,
            preferred,
            available.unwrap_or(f32::INFINITY),
            self.min[axis],
            self.max[axis].unwrap_or(f32::INFINITY),
        );
        Some(solver_length(
            if floor_to_padding_border {
                resolved.max(self.padding[axis] + self.border[axis])
            } else {
                resolved
            },
            true,
        ))
    }

    // Taffy's MaxContent ignores max_size. The incoming space is already margin-exclusive.
    pub(super) fn clamp_child_available_space(&self, input: &mut LayoutInput) {
        let [width, height] = std::array::from_fn(|axis| {
            let space = [input.available_space.width, input.available_space.height][axis];
            if let (AvailableSpace::MaxContent, Some(max)) = (space, self.max[axis]) {
                AvailableSpace::Definite(max.max(self.min[axis]))
            } else {
                space
            }
        });
        input.available_space = Size { width, height };
    }

    pub(super) fn lock_aspect_ratio(
        &self,
        ratio: f32,
        auto: [bool; 2],
        definite: [bool; 2],
        input: &mut LayoutInput,
    ) -> [bool; 2] {
        let known = input.known_dimensions;
        let mut dimensions = [known.width, known.height];
        for (axis, external_axis) in [LayoutAxis::X, LayoutAxis::Y].into_iter().enumerate() {
            let other = 1 - axis;
            if !auto[other] || dimensions[other].is_some() || !definite[axis] {
                continue;
            }
            let available = [input.available_space.width, input.available_space.height];
            derive_aspect_ratio_known_dimensions(
                AspectRatioSizing {
                    ratio: Some(ratio),
                    external_axis,
                    pending_flex_main_fraction: false,
                    preferred_external: self.preferred[axis],
                    min_external: self.min[axis],
                    max_external: self.max[axis].unwrap_or(f32::INFINITY),
                    padding_border_external: self.padding[axis] + self.border[axis],
                    padding_border_auto: self.padding[other] + self.border[other],
                },
                available.map(AvailableSpace::into_option),
                &mut dimensions,
            );
            if dimensions[other].is_some() {
                [input.known_dimensions.width, input.known_dimensions.height] =
                    dimensions.map(|value| value.map(|value| solver_length(value, true)));
                input.known_dimensions_are_definite = Size {
                    width: true,
                    height: true,
                };
                return [other == 0, other == 1];
            }
        }
        [false; 2]
    }
}
