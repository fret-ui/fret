//! Converts VM lengths to node-owned core lengths and caches sized styles.

use super::super::{BundleError, tree_error, vm};
use super::{LowerFaultKind, LowerFaults};
use crate::UiValue;
use fret_core::{
    NodeId, NodeStyle,
    layout::{AxisSizing, CalcOp, Length, ViewportMetrics},
};
use fret_loader::schema::BuiltinProp;
use smallvec::SmallVec;

#[derive(Clone, Copy)]
pub(in crate::runtime::mount) struct PixelUnits {
    pub(in crate::runtime::mount) density: vm::UnitScale,
    pub(in crate::runtime::mount) view: ViewportMetrics,
    pub(in crate::runtime::mount) bounds: [f32; 2],
    pub(in crate::runtime::mount) basis: fret_core::layout::PercentBasis,
}

impl PixelUnits {
    pub(in crate::runtime::mount) fn with_basis(
        mut self,
        basis: fret_core::layout::PercentBasis,
    ) -> Self {
        self.basis = basis;
        self
    }

    pub(in crate::runtime::mount) fn value_pixels(self, value: vm::ValueRef<'_>) -> Option<f32> {
        let length = value.as_length()?;
        if length.is_calc() {
            value.calc_pixels(
                self.density,
                self.view,
                self.basis.resolve(self.bounds, self.view.root_font_size()),
            )
        } else {
            self.pixels(length)
        }
    }

    pub(in crate::runtime::mount) fn pixels(self, length: vm::LengthValue) -> Option<f32> {
        use vm::LengthUnit::*;
        if length.is_calc() {
            return None;
        }
        if let Some(Length::Px(px)) = length.to_core(self.density) {
            return Some(px);
        }
        let [w, h] = self.view.size();
        let pixels = length
            .terms()
            .map(|(unit, coefficient)| {
                let factor = match unit {
                    Px => 1.0,
                    Dp => self.density.dp,
                    Rem => self.view.root_font_size() * self.density.rem,
                    Percent => {
                        return f64::from(
                            self.basis.resolve(self.bounds, self.view.root_font_size()),
                        ) * f64::from(coefficient)
                            / 100.0;
                    }
                    Vw => w / 100.0,
                    Vh => h / 100.0,
                    Vmin => w.min(h) / 100.0,
                    Vmax => w.max(h) / 100.0,
                };
                f64::from(coefficient) * f64::from(factor)
            })
            .sum::<f64>() as f32;
        pixels.is_finite().then_some(pixels)
    }

    pub(in crate::runtime::mount) fn for_font(mut self) -> Self {
        self.basis = fret_core::layout::PercentBasis::Font;
        self
    }
}

pub(super) struct PropertyFaults<'a> {
    pub(super) faults: &'a mut LowerFaults,
    pub(super) node: NodeId,
    pub(super) prop: BuiltinProp,
}

impl PropertyFaults<'_> {
    fn record(&mut self, kind: LowerFaultKind) {
        self.faults.record(self.node, self.prop.as_str(), kind);
    }

    pub(super) fn defer_paint(
        &mut self,
        style: &mut NodeStyle,
        source: vm::ValueRef<'_>,
        density: vm::UnitScale,
    ) {
        self.defer_field(style, self.prop.as_str(), Some(source), density);
    }

    pub(super) fn defer_field(
        &mut self,
        style: &mut NodeStyle,
        name: &str,
        source: Option<vm::ValueRef<'_>>,
        density: vm::UnitScale,
    ) {
        self.defer(source, density, |ops| {
            style.set_border_box_length(name, ops)
        });
    }

    pub(super) fn defer(
        &mut self,
        source: Option<vm::ValueRef<'_>>,
        density: vm::UnitScale,
        set: impl FnOnce(&[CalcOp]) -> Option<()>,
    ) {
        let Some(source) = source else {
            set(&[]);
            return;
        };
        if with_relative_program(source, density, set).is_none() {
            self.record(LowerFaultKind::InvalidLength);
        }
    }

    pub(super) fn length(
        &mut self,
        style: &mut NodeStyle,
        source: vm::ValueRef<'_>,
        value: vm::LengthValue,
        density: vm::UnitScale,
    ) -> Option<Length> {
        let length = if value.is_calc() {
            source
                .with_calc_program(value, density, |ops| style.calc_program(ops))
                .flatten()
        } else {
            computed_length(style, value, density)
        };
        if length.is_none() {
            self.record(LowerFaultKind::InvalidLength);
        }
        length
    }
}

pub(in crate::runtime::mount) fn with_relative_program<T>(
    source: vm::ValueRef<'_>,
    density: vm::UnitScale,
    use_ops: impl FnOnce(&[CalcOp]) -> Option<T>,
) -> Option<T> {
    match source.as_length().filter(|v| v.has_percent()) {
        Some(value) if value.is_calc() => source.with_calc_program(value, density, use_ops)?,
        Some(value) => {
            let mut ops = SmallVec::<[CalcOp; 16]>::new();
            for term in value.core_terms(density) {
                ops.push(CalcOp::Length(term));
                if ops.len() > 1 {
                    ops.push(CalcOp::Operator(fret_core::layout::CalcOperator::Add));
                }
            }
            use_ops(&ops)
        }
        None => use_ops(&[]),
    }
}

fn computed_length(
    style: &mut NodeStyle,
    value: vm::LengthValue,
    density: vm::UnitScale,
) -> Option<Length> {
    value
        .to_core(density)
        .or_else(|| style.linear_length(value.core_terms(density)))
}

#[derive(Clone, Copy, PartialEq)]
enum DeferredLength {
    Linear(vm::LengthValue<'static>),
    Program { start: usize, end: usize },
}

#[derive(Default, PartialEq)]
pub(super) struct ComputedLengths {
    axes: [Option<(BuiltinProp, vm::SizeValue<DeferredLength>)>; 2],
    offsets: [Option<DeferredLength>; 2],
    // One inline buffer for both axes, their bounds and offsets. Register IDs
    // expire after evaluation, so compare the actual operands on cache hits.
    ops: SmallVec<[CalcOp; 16]>,
}

pub(in crate::runtime::mount) type ComputedStyles = rustc_hash::FxHashMap<NodeId, ComputedStyle>;

pub(in crate::runtime::mount) struct ComputedStyle {
    lengths: ComputedLengths,
    style: NodeStyle,
    density: vm::UnitScale,
}

impl ComputedStyle {
    pub(in crate::runtime::mount) fn apply_placement(
        &mut self,
        placement: &super::super::virtual_window::Placement,
    ) {
        placement.apply(&mut self.style);
    }
}

impl ComputedLengths {
    fn defer(
        &mut self,
        source: vm::ValueRef<'_>,
        length: vm::LengthValue,
        density: vm::UnitScale,
    ) -> Option<DeferredLength> {
        if let Some(linear) = length.linear() {
            return Some(DeferredLength::Linear(linear));
        }
        let start = self.ops.len();
        source.with_calc_program(length, density, |ops| self.ops.extend_from_slice(ops))?;
        Some(DeferredLength::Program {
            start,
            end: self.ops.len(),
        })
    }

    fn resolve(
        &self,
        style: &mut NodeStyle,
        length: DeferredLength,
        density: vm::UnitScale,
    ) -> Option<Length> {
        match length {
            DeferredLength::Linear(value) => computed_length(style, value, density),
            DeferredLength::Program { start, end } => style.calc_program(&self.ops[start..end]),
        }
    }

    pub(super) fn has_width(&self) -> bool {
        self.axes[0].is_some()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.axes.iter().all(Option::is_none) && self.offsets.iter().all(Option::is_none)
    }

    fn prune_trailing_ops(&mut self) {
        let mut end = 0usize;
        let mut visit = |length: DeferredLength| {
            if let DeferredLength::Program { end: op_end, .. } = length {
                end = end.max(op_end);
            }
        };
        for (_, size) in self.axes.into_iter().flatten() {
            let _ = size.try_map(|length| {
                visit(length);
                Some(())
            });
        }
        for length in self.offsets.into_iter().flatten() {
            visit(length);
        }
        self.ops.truncate(end);
    }

    pub(super) fn project_axes(
        &mut self,
        style: &mut NodeStyle,
        [width, height]: [bool; 2],
        value: vm::ValueRef<'_>,
        density: vm::UnitScale,
        faults: &mut PropertyFaults<'_>,
    ) {
        if width {
            self.axes[0] = None;
        }
        if height {
            self.axes[1] = None;
        }
        self.prune_trailing_ops();
        let (axis, deferred) = match simple_sizing(value, density) {
            SimpleSizing::Ready(axis) => (axis, None),
            SimpleSizing::Deferred(size) => {
                let start = self.ops.len();
                let deferred = size.try_map(|length| self.defer(value, length, density));
                if deferred.is_none() {
                    self.ops.truncate(start);
                    faults.record(LowerFaultKind::InvalidSize);
                }
                (None, deferred.map(|size| (faults.prop, size)))
            }
            SimpleSizing::Invalid => {
                faults.record(LowerFaultKind::InvalidSize);
                (None, None)
            }
        };
        if width {
            self.axes[0] = deferred;
            style.w = axis;
        }
        if height {
            self.axes[1] = deferred;
            style.h = axis;
        }
    }

    pub(super) fn project_offset(
        &mut self,
        style: &mut NodeStyle,
        index: usize,
        value: vm::ValueRef<'_>,
        density: vm::UnitScale,
        faults: &mut PropertyFaults<'_>,
    ) {
        self.offsets[index] = None;
        self.prune_trailing_ops();
        let input = value.as_length();
        if input.is_none() && value.is_null() != Ok(true) {
            faults.record(LowerFaultKind::InvalidLength);
        }
        let length = input.and_then(|length| length.to_core(density));
        self.offsets[index] = input.filter(|_| length.is_none()).and_then(|length| {
            let deferred = self.defer(value, length, density);
            if deferred.is_none() {
                faults.record(LowerFaultKind::InvalidLength);
            }
            deferred
        });
        if index == 0 {
            style.offset_x = length;
        } else {
            style.offset_y = length;
        }
    }

    pub(super) fn resolve_style(
        &self,
        style: NodeStyle,
        density: vm::UnitScale,
        node: NodeId,
        faults: &mut LowerFaults,
    ) -> NodeStyle {
        if self.is_empty() {
            return style;
        }
        let mut resolved = style;
        for (index, size) in self.axes.into_iter().enumerate() {
            if let Some((prop, size)) = size {
                let axis = sizing(size, |length| self.resolve(&mut resolved, length, density))
                    .inspect_err(|_| {
                        faults.record(node, prop.as_str(), LowerFaultKind::InvalidSize)
                    })
                    .ok();
                if index == 0 {
                    resolved.w = axis;
                } else {
                    resolved.h = axis;
                }
            }
        }
        for (index, length) in self.offsets.into_iter().enumerate() {
            if let Some(length) = length {
                let offset = self.resolve(&mut resolved, length, density);
                if offset.is_none() {
                    faults.record(
                        node,
                        ["offset_x", "offset_y"][index],
                        LowerFaultKind::InvalidLength,
                    );
                }
                if index == 0 {
                    resolved.offset_x = offset;
                } else {
                    resolved.offset_y = offset;
                }
            }
        }
        resolved
    }

    pub(super) fn publish(
        self,
        mut style: NodeStyle,
        density: vm::UnitScale,
        node: &mut fret_core::NodeMut<'_>,
        cache: &mut ComputedStyles,
        faults: &mut LowerFaults,
    ) -> Result<(), BundleError> {
        // A projected table already owns reusable storage. Append computed
        // sizes in place instead of cloning that table into the sizing cache.
        if self.is_empty() || style.has_calc_lengths() {
            cache.remove(&node.id());
            let resolved = self.resolve_style(style, density, node.id(), faults);
            return node.set_style(resolved).map_err(tree_error);
        }
        if let Some(old) = cache.get_mut(&node.id())
            && old.lengths == self
            && old.density == density
            && update_computed_paint(&mut old.style, &mut style, node)?
        {
            return Ok(());
        }

        // The core style owns its calc table. Keep the evaluated operands so that
        // paint-only updates never need to reconstruct that table.
        // Only the snapshot enters the cache. The original may own the tree's
        // projection buffer even when the cascade emitted no paint programs.
        let snapshot = style.clone();
        let resolved = self.resolve_style(style, density, node.id(), faults);
        node.set_style(resolved).map_err(tree_error)?;
        cache.insert(
            node.id(),
            ComputedStyle {
                lengths: self,
                style: snapshot,
                density,
            },
        );
        Ok(())
    }
}

fn update_computed_paint(
    old: &mut NodeStyle,
    next: &mut NodeStyle,
    node: &mut fret_core::NodeMut<'_>,
) -> Result<bool, BundleError> {
    let opacity = std::mem::replace(&mut old.opacity, next.opacity);
    let background = std::mem::replace(&mut old.background, next.background);
    let text_color = std::mem::replace(&mut old.text_color, next.text_color);
    let border_color = std::mem::replace(&mut old.border_color, next.border_color);
    if *old != *next {
        old.opacity = opacity;
        old.background = background;
        old.text_color = text_color;
        old.border_color = border_color;
        return Ok(false);
    }
    // Paint setters may temporarily take the committed calc table. Return
    // projection storage first so that table cannot be mistaken for scratch.
    node.recycle_style_projection(std::mem::take(next));
    let next = old;
    if opacity != next.opacity {
        node.set_opacity(next.opacity).map_err(tree_error)?;
    }
    if background != next.background {
        node.set_background(next.background).map_err(tree_error)?;
    }
    if text_color != next.text_color {
        node.set_text_color(next.text_color).map_err(tree_error)?;
    }
    if border_color != next.border_color {
        let _ = node.apply_property("border-color", &UiValue::Color(next.border_color));
    }
    Ok(true)
}

// A mixed-unit operand needs the node's calc table. Query fast paths must
// leave it to normal projection, where a final failure is observable.
pub(super) enum SimpleSizing<'a> {
    Ready(Option<AxisSizing>),
    Deferred(vm::SizeValue<vm::LengthValue<'a>>),
    Invalid,
}

pub(super) fn simple_sizing(value: vm::ValueRef<'_>, density: vm::UnitScale) -> SimpleSizing<'_> {
    match value.as_size() {
        Some(size) => match sizing(size, |length| length.to_core(density)) {
            Ok(axis) => SimpleSizing::Ready(Some(axis)),
            Err(UnresolvedLength) => SimpleSizing::Deferred(size),
        },
        None if value.is_null() == Ok(true) => SimpleSizing::Ready(None),
        None => SimpleSizing::Invalid,
    }
}

struct UnresolvedLength;

fn sizing<L>(
    value: vm::SizeValue<L>,
    mut project: impl FnMut(L) -> Option<Length>,
) -> Result<fret_core::layout::AxisSizing, UnresolvedLength> {
    use fret_core::layout::AxisSizing as A;
    use vm::{SizeAtom as S, SizeValue::*};
    // Transpose finite bounds: deferring any operand defers the whole axis.
    let mut resolve = |length| project(length).ok_or(UnresolvedLength);
    Ok(match value {
        Simple(S::Auto) => A::Auto,
        Simple(S::Fit) => A::Fit,
        Simple(S::Fr(n)) => A::Fr(n),
        Simple(S::SplitLead) => A::SplitLead,
        Simple(S::FlexFit(n)) => A::FlexFit(n),
        Simple(S::Length(value)) => A::Length(resolve(value)?),
        LengthClamp {
            min,
            preferred,
            max,
        } => A::Clamp {
            min: resolve(min)?,
            value: resolve(preferred)?,
            max: max
                .finite()
                .map(&mut resolve)
                .transpose()?
                .unwrap_or(Length::Auto),
        },
        FrClamp { min, fr, max } => A::ClampFr {
            min: resolve(min)?,
            fr,
            max: max.finite().map(&mut resolve).transpose()?,
        },
        BoundedFit { min, max } => A::BoundedFit {
            min: resolve(min)?,
            max: max.finite().map(&mut resolve).transpose()?,
        },
        ShrinkableFit { min } => A::ShrinkableFit { min: resolve(min)? },
    })
}

pub(super) fn grid_tracks(
    style: &mut NodeStyle,
    value: vm::ValueRef<'_>,
    density: vm::UnitScale,
    faults: &mut PropertyFaults<'_>,
) -> Option<Vec<fret_core::layout::GridTrack>> {
    use fret_core::layout::{GridMax, GridMin, GridTrack, RepetitionCount, TrackSize};
    use vm::TrackBreadth as B;
    let count = value.len()?;
    if count > 64 {
        return None;
    }
    let mut tracks = Vec::with_capacity(count);
    let mut automatic = false;
    for i in 0..count {
        let vm::TrackValue { min, max, repeat } = value.field(i)?.as_track()?;
        let copies = match repeat {
            RepetitionCount::Count(n) => usize::from(n),
            _ if automatic => return None,
            _ => {
                automatic = true;
                1
            }
        };
        if tracks.len() + copies > 64 {
            return None;
        }
        let min = match min {
            B::Auto => GridMin::Length(Length::Auto),
            B::Fit => GridMin::MaxContent,
            B::Length(v) => GridMin::Length(faults.length(style, value, v, density)?),
            _ => return None,
        };
        let max = match max {
            B::Auto => GridMax::Length(Length::Auto),
            B::Fit => GridMax::MaxContent,
            B::Length(v) => GridMax::Length(faults.length(style, value, v, density)?),
            B::Fraction(n) => GridMax::Fraction(n),
            B::FitContent(v) => GridMax::FitContent(faults.length(style, value, v, density)?),
        };
        let track = TrackSize::new(min, max);
        match repeat {
            RepetitionCount::Count(_) => {
                tracks.extend(std::iter::repeat_n(GridTrack::Single(track), copies))
            }
            count => tracks.push(GridTrack::Repeat {
                count,
                tracks: vec![track],
                line_names: Vec::new(),
            }),
        }
    }
    Some(tracks)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn density_overflow_reports_each_unrepresentable_projection() {
        let dp = DeferredLength::Linear(vm::LengthValue::Unit(vm::LengthUnit::Dp, f32::MAX));
        let size = vm::SizeValue::Simple(vm::SizeAtom::Length(dp));
        let lengths = ComputedLengths {
            axes: [Some((BuiltinProp::W, size)), None],
            offsets: [None, Some(dp)],
            ..Default::default()
        };
        let mut faults = LowerFaults::default();
        let style = lengths.resolve_style(
            NodeStyle::default(),
            vm::UnitScale::new(None, 2.0),
            NodeId::default(),
            &mut faults,
        );
        assert_eq!((style.w, style.offset_y), (None, None));
        assert_eq!(faults.count, 2);
        assert_eq!(faults.samples[0].property(), "w");
        assert_eq!(faults.samples[0].kind(), LowerFaultKind::InvalidSize);
        assert_eq!(faults.samples[1].property(), "offset_y");
        assert_eq!(faults.samples[1].kind(), LowerFaultKind::InvalidLength);
    }

    #[test]
    fn pruning_trailing_ops_resets_empty_computed_lengths() {
        let mut lengths = ComputedLengths::default();
        lengths.ops.push(CalcOp::Length(Length::Px(24.0)));
        lengths.ops.push(CalcOp::Length(Length::Rem(1.0)));
        lengths
            .ops
            .push(CalcOp::Operator(fret_core::layout::CalcOperator::Max));
        lengths.axes[1] = Some((
            BuiltinProp::H,
            vm::SizeValue::Simple(vm::SizeAtom::Length(DeferredLength::Program {
                start: 0,
                end: 3,
            })),
        ));
        assert!(!lengths.is_empty());
        lengths.axes[1] = None;
        lengths.prune_trailing_ops();
        assert!(lengths.is_empty());
        assert!(lengths.ops.is_empty());
        assert!(lengths == ComputedLengths::default());
    }
}
