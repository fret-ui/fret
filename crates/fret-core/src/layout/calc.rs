use std::{cell::Cell, fmt, fmt::Write};

use slotmap::Key;
use smallvec::SmallVec;
use taffy::style::{CalcHandle, LengthPercentage};

use super::{Direction, Length, UnitFlags, ViewportMetrics};
use crate::{NodeId, UiValue};

const MAX_OPS: usize = 128;
// Local IDs fit in the index portion of a Taffy handle. This tag is outside that range.
// A tagged list's remaining cells encode a postfix sequence of lengths, scalars and opcodes.
const EXPRESSION_TAG: u32 = u32::MAX;
type Ops = SmallVec<[Op; 16]>;

/// An expression index local to the [`crate::NodeStyle`] that created it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct CalcId(u32);

/// Compact `NodeStyle` calc storage: 8 bytes when a node has no `calc()` or
/// deferred `%` rules, while reusing one boxed table across live projections.
#[derive(Debug, Default)]
pub(crate) struct StyleCalcs(pub(crate) Option<Box<CalcLengths>>);

impl Clone for StyleCalcs {
    fn clone(&self) -> Self {
        match self.0.as_deref() {
            Some(calcs) if !calcs.is_empty() => Self(Some(Box::new(calcs.clone()))),
            _ => Self(None),
        }
    }
}

impl PartialEq for StyleCalcs {
    fn eq(&self, other: &Self) -> bool {
        fn active(calcs: &StyleCalcs) -> Option<&CalcLengths> {
            calcs.0.as_deref().filter(|c| !c.is_empty())
        }
        active(self) == active(other)
    }
}

impl StyleCalcs {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.as_deref().is_none_or(CalcLengths::is_empty)
    }

    pub(crate) fn as_deref(&self) -> Option<&CalcLengths> {
        self.0.as_deref()
    }

    pub(crate) fn as_deref_mut(&mut self) -> Option<&mut CalcLengths> {
        self.0.as_deref_mut()
    }

    pub(crate) fn get_or_insert_mut(&mut self) -> &mut CalcLengths {
        self.0.get_or_insert_with(Box::default)
    }

    pub(crate) fn clear_overridden(&mut self, name: &str) -> bool {
        self.0
            .as_deref_mut()
            .is_some_and(|calcs| calcs.clear_overridden(name))
    }

    pub(crate) fn read(&mut self, value: &UiValue) -> Option<Length> {
        if let Some(length) = value.length() {
            return match length {
                Length::Calc(id) => self.0.as_deref()?.get(id).map(|_| length),
                _ => Some(length),
            };
        }
        if let Some(text) = value.as_str() {
            let ops = parse_ops(text)?;
            let info = inspect(ops.iter().copied().map(Some))?;
            return self.get_or_insert_mut().intern(&ops, info, false);
        }
        let (ops, info) = decode_expression(value)?;
        self.get_or_insert_mut().intern(&ops, info, false)
    }
}

/// The expression table owned by an authored style. Use `NodeStyle::apply_property` to add lengths.
#[derive(Debug, Default, Clone, PartialEq)]
// Stable slot indices are exposed to the solver. Instructions share a single
// reusable buffer so retiring one program never frees its spill capacity.
pub struct CalcLengths {
    slots: SmallVec<[Option<Entry>; 4]>,
    ops: SmallVec<[Op; 5]>,
}

type LayoutEntry<'a> = (usize, Option<PaintLength>, Option<f32>, bool, &'a [Op]);

#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Percent(PaintLength, f32),
    Program(Expression),
}
impl Entry {
    fn program(&self) -> Option<&Expression> {
        if let Self::Program(p) = self {
            Some(p)
        } else {
            None
        }
    }
    fn target(&self) -> Option<PaintLength> {
        match self {
            Self::Percent(target, _) => Some(*target),
            Self::Program(p) => p.paint,
        }
    }
    fn resolve(&self, table: &CalcLengths, view: ViewportMetrics, basis: f32) -> f32 {
        match self {
            Self::Percent(_, part) => basis * (*part / 100.0),
            Self::Program(p) => p.resolve(table, view, basis),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct LengthContext<'a> {
    pub(super) viewport: ViewportMetrics,
    pub(super) direction: Direction,
    pub(super) units: &'a Cell<UnitFlags>,
    pub(super) calcs: Option<(NodeId, &'a CalcLengths)>,
}

impl LengthContext<'_> {
    pub(super) fn calc(self, id: CalcId, non_negative: bool) -> LengthPercentage {
        let Some((node, calcs)) = self.calcs else {
            return LengthPercentage::length(0.0);
        };
        let Some(expr) = calcs.get(id) else {
            return LengthPercentage::length(0.0);
        };
        self.units.set(self.units.get() | expr.units);
        if expr.percent {
            LengthPercentage::calc(CalcHandle::from_bits(
                (u64::from(node_index(node)) << 32)
                    | u64::from(crate::runtime::encode_calc_handle(id.0, non_negative)),
            ))
        } else {
            LengthPercentage::length(super::node::solver_length(
                expr.resolve(calcs, self.viewport, 0.0),
                non_negative,
            ))
        }
    }
}

pub(super) fn node_index(node: NodeId) -> u32 {
    node.data().as_ffi() as u32
}

pub(super) fn decode(handle: CalcHandle) -> Option<(u32, CalcId, bool)> {
    let bits = handle.to_bits();
    let (non_negative, index) = crate::runtime::decode_calc_handle(bits as u32)?;
    Some(((bits >> 32) as u32, CalcId(index as u32), non_negative))
}

impl CalcLengths {
    /// Maximum size of a flattened length expression, including operands.
    pub const MAX_OPS: usize = MAX_OPS;

    pub(crate) fn program(&mut self, ops: &[Op]) -> Option<Length> {
        if !(2..=MAX_OPS).contains(&ops.len()) {
            return None;
        }
        let info = inspect(ops.iter().copied().map(Some))?;
        (info.result == Dimension::Length).then_some(())?;
        self.intern(ops, info, true)
    }

    /// Evaluates a postfix length for a property whose percentage basis is already known.
    pub fn resolve_program(ops: &[Op], viewport: ViewportMetrics, basis: f32) -> Option<f32> {
        if !(2..=MAX_OPS).contains(&ops.len())
            || inspect(ops.iter().copied().map(Some))?.result != Dimension::Length
        {
            return None;
        }
        resolve_ops(ops, viewport, basis, true)
    }

    pub(crate) fn resolve_encoded(
        value: &UiValue,
        view: ViewportMetrics,
        basis: f32,
    ) -> Option<f32> {
        evaluate(Self::decode_program(value)?, view, basis, true)
    }

    /// Packs a checked postfix length for transport across value bindings.
    pub fn encode_program(ops: &[Op]) -> Option<UiValue> {
        if !(2..=MAX_OPS).contains(&ops.len())
            || inspect(ops.iter().copied().map(Some))?.result != Dimension::Length
        {
            return None;
        }
        Some(Self::pack(ops.iter().copied()))
    }

    fn pack(ops: impl Iterator<Item = Op>) -> UiValue {
        UiValue::List(
            std::iter::once(UiValue::Length(Length::Calc(CalcId(EXPRESSION_TAG))))
                .chain(ops.map(Op::encode))
                .collect(),
        )
    }

    /// Reads a checked postfix length without converting the expression to text.
    pub fn decode_program(value: &UiValue) -> Option<impl Iterator<Item = Op> + '_> {
        Self::expression_op_count(value)?;
        Some(expression_ops(value)?.flatten())
    }

    /// Identifies the reserved calc carrier, including malformed programs.
    pub fn has_expression_tag(value: &UiValue) -> bool {
        expression_cells(value).is_some()
    }

    /// Returns whether a value carries a well-formed, layout-independent length program.
    pub fn is_expression(value: &UiValue) -> bool {
        Self::expression_op_count(value).is_some()
    }

    /// Validates a length program and returns the instruction count for admission budgets.
    pub fn expression_op_count(value: &UiValue) -> Option<usize> {
        let ops = expression_ops(value)?;
        let count = ops.len();
        (inspect(ops)?.result == Dimension::Length).then_some(count)
    }

    /// Checks the expression syntax accepted by `NodeStyle::calc_length`.
    pub fn is_valid_text(text: &str) -> bool {
        parse_ops(text).is_some_and(|ops| inspect(ops.into_iter().map(Some)).is_some())
    }

    /// Composes finite lengths, scalars and existing calc operands into a bounded length program.
    /// The operator is one of `+`, `-`, `*`, `/`, `negate`, `min`, `max` or `clamp`.
    /// Clamp takes its lower bound, preferred value and upper bound in that order.
    pub fn compose(operator: &str, operands: &[UiValue]) -> Option<UiValue> {
        let operator = Operator::named(operator)?;
        (operands.len() == operator.arity()).then_some(())?;
        let mut ops = Ops::new();
        let mut dimensions = SmallVec::<[Dimension; 3]>::new();
        for operand in operands {
            let start = ops.len();
            match operand {
                UiValue::List(_) => {
                    let program = expression_ops(operand)?;
                    (start + program.len() < MAX_OPS).then_some(())?;
                    for op in program {
                        ops.push(op?);
                    }
                }
                UiValue::Str(text) if text.starts_with("calc(") && text.ends_with(')') => {
                    let program = parse_ops(text)?;
                    (start + program.len() < MAX_OPS).then_some(())?;
                    ops.extend(program);
                }
                value => ops.push(Op::operand(value)?),
            }
            (ops.len() < MAX_OPS).then_some(())?;
            let info = inspect(ops[start..].iter().copied().map(Some))?;
            if info.result == Dimension::Scalar
                && matches!(operand, UiValue::List(_) | UiValue::Str(_))
            {
                return None;
            }
            dimensions.push(info.result);
        }
        (operator.result(&dimensions)? == Dimension::Length).then_some(())?;
        ops.push(Op::Operator(operator));
        Some(Self::pack(ops.into_iter()))
    }

    /// Formats a length program for an API that takes CSS-like layout text.
    pub fn expression_text(value: &UiValue) -> Option<String> {
        let (ops, _) = decode_expression(value)?;
        let mut starts = [0; MAX_OPS];
        for (index, op) in ops.iter().enumerate() {
            let mut start = index;
            for _ in 0..op.arity() {
                start = starts[start - 1];
            }
            starts[index] = start;
        }
        let mut text = String::from("calc(");
        write_node(&ops, &starts, ops.len() - 1, 0, &mut text).ok()?;
        text.push(')');
        Some(text)
    }

    pub(crate) fn read(&mut self, value: &UiValue) -> Option<Length> {
        if let Some(length) = value.length() {
            return match length {
                Length::Calc(id) => self.get(id).map(|_| length),
                _ => Some(length),
            };
        }
        if let Some(text) = value.as_str() {
            return self.parse(text);
        }
        let (ops, info) = decode_expression(value)?;
        self.intern(&ops, info, false)
    }

    pub(crate) fn parse(&mut self, text: &str) -> Option<Length> {
        let ops = parse_ops(text)?;
        let info = inspect(ops.iter().copied().map(Some))?;
        self.intern(&ops, info, false)
    }

    pub(crate) fn linear(&mut self, terms: impl IntoIterator<Item = Length>) -> Option<Length> {
        let mut ops = Ops::new();
        for length in terms {
            if ops.len() + 2 > MAX_OPS {
                return None;
            }
            ops.push(Op::Length(length));
            if ops.len() > 1 {
                ops.push(Op::Operator(Operator::Add));
            }
        }
        let info = inspect(ops.iter().copied().map(Some))?;
        self.intern(&ops, info, false)
    }

    fn intern(&mut self, ops: &[Op], info: ProgramInfo, min_wins: bool) -> Option<Length> {
        if let Some(index) = self.slots.iter().position(|entry| {
            entry.as_ref().and_then(Entry::program).is_some_and(|expr| {
                expr.min_wins == min_wins
                    && expr.paint.is_none()
                    && &self.ops[expr.ops.clone()] == ops
            })
        }) {
            return Some(Length::Calc(CalcId(index as u32)));
        }
        let expr = Expression {
            min_wins,
            paint: None,
            ops: self.append_ops(ops),
            units: info.units,
            percent: info.percent,
        };
        let index = if let Some(index) = self.slots.iter().position(Option::is_none) {
            self.slots[index] = Some(Entry::Program(expr));
            index
        } else {
            let index = self.slots.len();
            if index > crate::runtime::CALC_POOL_INDEX_MASK as usize {
                return None;
            }
            self.slots.push(Some(Entry::Program(expr)));
            index
        };
        Some(Length::Calc(CalcId(index as u32)))
    }

    fn append_ops(&mut self, ops: &[Op]) -> std::ops::Range<usize> {
        let start = self.ops.len();
        self.ops.extend_from_slice(ops);
        start..self.ops.len()
    }

    // Only successful authored writes retire programs. Solver feedback writes
    // resolved pixels to presentation without replacing the authored value.
    pub(crate) fn clear_overridden(&mut self, name: &str) -> bool {
        use PaintLength::*;
        let mut changed = false;
        for i in 0..self.slots.len() {
            let Some(target) = self.slots[i].as_ref().and_then(Entry::target) else {
                continue;
            };
            let replaced = match name {
                "radius" => matches!(target, Radius | LogicalCorner(_)),
                "radius-start" | "radius_start" => matches!(target, LogicalCorner(0 | 3)),
                "radius-end" | "radius_end" => matches!(target, LogicalCorner(1 | 2)),
                "radius-top" | "radius_top" => matches!(target, LogicalCorner(0 | 1)),
                "radius-bottom" | "radius_bottom" => matches!(target, LogicalCorner(2 | 3)),
                "radius-top-start" => target == LogicalCorner(0),
                "radius-top-end" => target == LogicalCorner(1),
                "radius-bottom-end" => target == LogicalCorner(2),
                "radius-bottom-start" => target == LogicalCorner(3),
                "translate-x" => target == Translate(0),
                "translate-y" => target == Translate(1),
                "filter-blur" => target == FilterBlur,
                "backdrop-blur" => target == BackdropBlur,
                "stroke-width" => target == StrokeWidth,
                "border-width" => target == Border(0),
                "border-left-width" => target == Border(1),
                "border-right-width" => target == Border(2),
                "border-top-width" => target == Border(3),
                "border-bottom-width" => target == Border(4),
                "border-start-width" => target == Border(5),
                "border-end-width" => target == Border(6),
                "ring-width" => target == RingWidth,
                "ring-offset" => target == RingOffset,
                "box-shadow" => matches!(target, BoxShadow(..)),
                _ => false,
            };
            if replaced {
                self.clear_slot(i);
                changed = true;
            }
        }
        changed
    }

    fn clear_slot(&mut self, i: usize) {
        let Some(Entry::Program(old)) = self.slots[i].take() else {
            return;
        };
        let count = old.ops.len();
        self.ops.drain(old.ops.clone());
        for entry in self.slots.iter_mut().flatten() {
            if let Entry::Program(p) = entry
                && p.ops.start >= old.ops.end
            {
                p.ops.start -= count;
                p.ops.end -= count;
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        self.slots.clear();
        self.ops.clear();
    }

    pub(crate) fn spilled(&self) -> bool {
        self.slots.spilled() || self.ops.spilled()
    }

    pub(crate) fn copy_from(&mut self, source: &Self) {
        self.reset();
        self.slots.extend(source.slots.iter().cloned());
        self.ops.extend_from_slice(&source.ops);
    }

    pub(super) fn border_lengths(&self, node: NodeId) -> Option<[Option<LengthPercentage>; 7]> {
        let mut lengths = [None; 7];
        let mut found = false;
        for (index, slot) in self.slots.iter().enumerate() {
            if let Some(PaintLength::Border(side)) = slot.as_ref().and_then(Entry::target) {
                let handle = (u64::from(node_index(node)) << 32)
                    | u64::from(crate::runtime::encode_calc_handle(index as u32, true));
                lengths[usize::from(side)] = Some(match slot {
                    Some(Entry::Percent(_, percent)) => {
                        LengthPercentage::percent(percent.max(0.0) / 100.0)
                    }
                    _ => LengthPercentage::calc(CalcHandle::from_bits(handle)),
                });
                found = true;
            }
        }
        found.then_some(lengths)
    }

    pub(crate) fn same_layout(&self, other: Option<&Self>) -> bool {
        // Paint edits may relocate an otherwise identical layout program.
        let mut other = other.into_iter().flat_map(Self::layout_entries);
        self.layout_entries()
            .all(|entry| other.next() == Some(entry))
            && other.next().is_none()
    }

    fn layout_entries(&self) -> impl Iterator<Item = LayoutEntry<'_>> {
        self.slots.iter().enumerate().filter_map(|(index, slot)| {
            let entry = slot.as_ref()?;
            let target = entry.target();
            if !matches!(target, None | Some(PaintLength::Border(_))) {
                return None;
            }
            Some(match entry {
                Entry::Percent(_, part) => (index, target, Some(*part), false, &[][..]),
                Entry::Program(p) => (index, target, None, p.min_wins, &self.ops[p.ops.clone()]),
            })
        })
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub(crate) fn retain(&mut self, used: &[CalcId]) {
        for index in 0..self.slots.len() {
            if !used.contains(&CalcId(index as u32))
                && !self.slots[index]
                    .as_ref()
                    .is_some_and(|e| e.target().is_some())
            {
                self.clear_slot(index);
            }
        }
        self.slots.truncate(
            self.slots
                .iter()
                .rposition(Option::is_some)
                .map_or(0, |last| last + 1),
        );
    }

    fn get(&self, id: CalcId) -> Option<&Expression> {
        self.slots
            .get(id.0 as usize)?
            .as_ref()
            .and_then(Entry::program)
    }

    pub(super) fn resolve(&self, id: CalcId, viewport: ViewportMetrics, basis: f32) -> f32 {
        self.slots
            .get(id.0 as usize)
            .and_then(Option::as_ref)
            .map_or(0.0, |expr| expr.resolve(self, viewport, basis))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaintLength {
    Radius,
    LogicalCorner(u8),
    Translate(u8),
    Border(u8),
    BoxShadow(u8, u8),
    RingWidth,
    RingOffset,
    ShadowOffset(u8),
    TextOutline,
    TextShadowOffset(u8),
    TextShadowBlur,
    ShadowBlur,
    StrokeWidth,
    FilterBlur,
    BackdropBlur,
}

/// Reference dimension of a relative visual length.
#[derive(Debug, Clone, Copy)]
pub enum PercentBasis {
    /// Horizontal translation or offset.
    Width,
    /// Vertical translation or offset.
    Height,
    /// Isotropic paint extent.
    MinEdge,
    /// Typography relative to the root font.
    Font,
}
impl PercentBasis {
    /// Resolve against the last definite border box and font metrics.
    pub fn resolve(self, [w, h]: [f32; 2], font: f32) -> f32 {
        match self {
            Self::Width => w,
            Self::Height => h,
            Self::MinEdge => w.min(h),
            Self::Font => font,
        }
        .max(0.)
    }
    /// The shadow record stores offsets at ordinals three and four.
    pub fn shadow(field: usize) -> Self {
        match field {
            3 => Self::Width,
            4 => Self::Height,
            _ => Self::MinEdge,
        }
    }
}
impl PaintLength {
    fn basis(self) -> PercentBasis {
        match self {
            Self::Translate(0) | Self::ShadowOffset(0) | Self::TextShadowOffset(0) => {
                PercentBasis::Width
            }
            Self::Translate(_) | Self::ShadowOffset(_) | Self::TextShadowOffset(_) => {
                PercentBasis::Height
            }
            Self::BoxShadow(_, field) => PercentBasis::shadow(field.into()),
            _ => PercentBasis::MinEdge,
        }
    }
}
impl crate::NodeStyle {
    /// Whether the style already carries programs that must travel with its
    /// local slots when resolving additional computed sizes.
    pub fn has_calc_lengths(&self) -> bool {
        !self.calcs.is_empty()
    }

    /// Authored translation for an implicit keyframe, before the border box
    /// is known. Preserve the same encoding as an explicit keyframe stop.
    pub fn relative_translation(&self, axis: usize) -> Option<UiValue> {
        let calcs = self.calcs.as_deref()?;
        let target = PaintLength::Translate(u8::try_from(axis).ok()?);
        let entry = calcs
            .slots
            .iter()
            .flatten()
            .find(|e| e.target() == Some(target))?;
        match entry {
            Entry::Percent(_, part) => Some(UiValue::Length(Length::Percent(*part))),
            Entry::Program(p) => CalcLengths::encode_program(&calcs.ops[p.ops.clone()]),
        }
    }

    /// Retain a checked paint program until the border box is definite. An empty
    /// program clears a preceding declaration when the cascade supplies pixels.
    pub fn set_border_box_length(&mut self, name: &str, ops: &[Op]) -> Option<()> {
        let target = match name {
            "border_width" => PaintLength::Border(0),
            "border_left_width" => PaintLength::Border(1),
            "border_right_width" => PaintLength::Border(2),
            "border_top_width" => PaintLength::Border(3),
            "border_bottom_width" => PaintLength::Border(4),
            "border_start_width" => PaintLength::Border(5),
            "border_end_width" => PaintLength::Border(6),
            "x" => PaintLength::Translate(0),
            "y" => PaintLength::Translate(1),
            "text_outline.width" => PaintLength::TextOutline,
            "text_shadow.offset_x" => PaintLength::TextShadowOffset(0),
            "text_shadow.offset_y" => PaintLength::TextShadowOffset(1),
            "text_shadow.blur" => PaintLength::TextShadowBlur,
            "outline.width" => PaintLength::RingWidth,
            "outline.offset" => PaintLength::RingOffset,
            "drop_shadow.x" => PaintLength::ShadowOffset(0),
            "drop_shadow.y" => PaintLength::ShadowOffset(1),
            "drop_shadow.blur" => PaintLength::ShadowBlur,
            "radius" => PaintLength::Radius,
            "radius_top_start" => PaintLength::LogicalCorner(0),
            "radius_top_end" => PaintLength::LogicalCorner(1),
            "radius_bottom_end" => PaintLength::LogicalCorner(2),
            "radius_bottom_start" => PaintLength::LogicalCorner(3),
            "stroke_width" => PaintLength::StrokeWidth,
            "filter_blur" => PaintLength::FilterBlur,
            "backdrop_blur" => PaintLength::BackdropBlur,
            _ => return None,
        };
        self.set_relative_length(target, ops)
    }

    /// Install one property of a particular shadow layer in the ordered stack.
    pub fn set_shadow_length(&mut self, layer: u8, field: u8, ops: &[Op]) -> Option<()> {
        (layer < 4 && matches!(field, 0 | 3..=5)).then_some(())?;
        self.set_relative_length(PaintLength::BoxShadow(layer, field), ops)
    }

    fn set_relative_length(&mut self, target: PaintLength, ops: &[Op]) -> Option<()> {
        if ops.is_empty() {
            if let Some(calcs) = self.calcs.as_deref_mut()
                && let Some(i) = calcs
                    .slots
                    .iter()
                    .position(|s| s.as_ref().and_then(Entry::target) == Some(target))
            {
                calcs.clear_slot(i);
            }
            return Some(());
        }
        let info = inspect(ops.iter().copied().map(Some))?;
        (ops.len() <= MAX_OPS && info.result == Dimension::Length).then_some(())?;
        let calcs = self.calcs.get_or_insert_mut();
        let existing = calcs
            .slots
            .iter()
            .position(|s| s.as_ref().and_then(Entry::target) == Some(target));
        // Preserve layout indices and reuse any spilled instruction buffer.
        let i = existing
            .or_else(|| calcs.slots.iter().position(Option::is_none))
            .unwrap_or_else(|| {
                calcs.slots.push(None);
                calcs.slots.len() - 1
            });
        calcs.clear_slot(i);
        calcs.slots[i] = Some(if let [Op::Length(Length::Percent(part))] = ops {
            Entry::Percent(target, *part)
        } else {
            Entry::Program(Expression {
                ops: calcs.append_ops(ops),
                units: info.units,
                percent: info.percent,
                min_wins: true,
                paint: Some(target),
            })
        });
        Some(())
    }
}

impl crate::UiTree {
    pub(super) fn resolve_border_box_lengths(&mut self) {
        if self.styles.calcs.is_empty() {
            return;
        }
        for index in 0..self.layout.changed.len() {
            let id = self.layout.changed[index];
            let Some(table) = self.styles.calcs.get(id) else {
                continue;
            };
            let Some(layout) = self.layout.nodes.get(id) else {
                continue;
            };
            if self.layout.is_exiting(id) {
                continue;
            }
            let size = layout.measured.size;
            let bounds = [size.width, size.height];
            let mut text = None;
            let old_ink = self.band_ink_key(id);
            let mut stroke_changed = false;
            let mut blurs = [None; 2];
            let mut translate = [None; 2];
            for expr in table.slots.iter().flatten() {
                let Some(target) = expr.target() else {
                    continue;
                };
                let Some(view) = self.layout_view(id) else {
                    continue;
                };
                let raw = expr.resolve(
                    table,
                    view,
                    target.basis().resolve(bounds, view.root_font_size),
                );
                let px = raw.max(0.0);
                match target {
                    PaintLength::Border(side) => {
                        let border = layout.measured.border;
                        match side {
                            0 => {
                                self.styles.visual[id].border_width = layout.uniform_border.max(0.0)
                            }
                            1..=4 => {
                                if let Some(edges) = self.styles.border_widths.get_mut(id) {
                                    let i = usize::from(side - 1);
                                    edges[i] = Some(
                                        [border.left, border.right, border.top, border.bottom][i]
                                            .max(0.0),
                                    );
                                }
                            }
                            _ => {
                                if let Some(edges) = self.styles.border_inline_widths.get_mut(id) {
                                    let i = usize::from(side - 5);
                                    edges[i] = Some(
                                        if (i == 0) != self.layout.direction(id).is_rtl() {
                                            border.left
                                        } else {
                                            border.right
                                        }
                                        .max(0.0),
                                    );
                                }
                            }
                        }
                    }
                    PaintLength::BoxShadow(layer, field) => {
                        if let Some(shadow) = self
                            .styles
                            .decorations
                            .get_mut(id)
                            .and_then(|d| d.shadows.get_mut(usize::from(layer)))
                        {
                            match field {
                                0 => *shadow.blur_mut() = px,
                                3 => shadow.offset_mut()[0] = raw,
                                4 => shadow.offset_mut()[1] = raw,
                                _ => *shadow.spread_mut() = raw,
                            }
                        }
                    }
                    PaintLength::Translate(i) => translate[usize::from(i)] = Some(raw),
                    PaintLength::RingWidth | PaintLength::RingOffset => {
                        if let Some(ring) = self.styles.decorations.get_mut(id) {
                            if target == PaintLength::RingWidth {
                                ring.ring_width = px;
                            } else {
                                ring.ring_offset = raw;
                            }
                        }
                    }
                    PaintLength::ShadowOffset(_) | PaintLength::ShadowBlur => {
                        if let Some(Some(shadow)) = self.styles.drop_shadows.get_mut(id) {
                            if let PaintLength::ShadowOffset(i) = target {
                                shadow.offset[usize::from(i)] = raw;
                            } else {
                                shadow.blur = px;
                            }
                        }
                    }
                    PaintLength::TextOutline
                    | PaintLength::TextShadowOffset(_)
                    | PaintLength::TextShadowBlur => {
                        let effects = text.get_or_insert_with(|| self.text_effects(id));
                        match target {
                            PaintLength::TextOutline => {
                                if let Some(stroke) = &mut effects.stroke {
                                    stroke.width = px;
                                }
                            }
                            PaintLength::TextShadowOffset(i) => {
                                if let Some(shadow) = &mut effects.shadow {
                                    shadow.offset[usize::from(i)] = raw;
                                }
                            }
                            _ => effects.shadow_blur = px,
                        }
                    }
                    PaintLength::Radius => {
                        self.styles.visual[id].corners = fret_render::Corners {
                            top_left: px,
                            top_right: px,
                            bottom_left: px,
                            bottom_right: px,
                        }
                    }
                    PaintLength::LogicalCorner(index) => {
                        if let Some(corners) = self.styles.logical_corners.get_mut(id) {
                            corners[usize::from(index)] = Some(px);
                        }
                    }
                    PaintLength::StrokeWidth => {
                        if let Some(crate::NodeKind::Icon(icon)) = self.kinds.get_mut(id) {
                            stroke_changed |= icon.set_logical_stroke_width(px);
                        }
                    }
                    PaintLength::FilterBlur => blurs[0] = Some(px),
                    PaintLength::BackdropBlur => blurs[1] = Some(px),
                }
            }
            if let Some(effects) = text {
                self.set_node_text_paints_with_blur(
                    id,
                    effects.stroke,
                    effects.shadow,
                    effects.shadow_blur,
                );
            }
            if translate.iter().any(Option::is_some) {
                let mut transform = self.transform(id).unwrap_or_default();
                use crate::behaviors::MotionProperty::{TranslateX, TranslateY};
                for ((dst, src), lane) in transform
                    .translate
                    .iter_mut()
                    .zip(translate)
                    .zip([TranslateX, TranslateY])
                {
                    // A running track owns presentation. Its underlying value
                    // must still follow layout for the eventual restore.
                    if let Some(value) = src
                        && !self.update_animation_base(id, lane, &UiValue::F64(f64::from(value)))
                    {
                        *dst = value;
                    }
                }
                self.write_transform(id, transform);
            }
            // Blur columns are sparse. A zero intrinsic basis need not have
            // created the column, so publish through normal style storage.
            for (name, px) in ["filter-blur", "backdrop-blur"].into_iter().zip(blurs) {
                if let Some(px) = px
                    && self.styles.write_resolved_blur(id, name, px)
                {
                    self.mark_dirty(id, crate::DirtyFlags::PAINT);
                }
            }
            if stroke_changed || old_ink != self.band_ink_key(id) {
                self.ink_extent_changed(id);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
struct Expression {
    min_wins: bool,
    paint: Option<PaintLength>,
    ops: std::ops::Range<usize>,
    units: UnitFlags,
    percent: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
/// One instruction in a postfix layout length expression.
pub enum Op {
    /// Push a finite unit length.
    Length(Length),
    /// Push a dimensionless factor.
    Scalar(f32),
    /// Apply an operator to the preceding operands.
    Operator(Operator),
}

impl Op {
    fn operand(value: &UiValue) -> Option<Self> {
        if let UiValue::Length(length) = value {
            return Some(Self::Length(*length));
        }
        let number = match value {
            UiValue::I64(value) => (*value) as f64,
            value => value.as_f64()?,
        } as f32;
        number.is_finite().then_some(Self::Scalar(number))
    }

    fn decode(value: &UiValue) -> Option<Self> {
        Some(match value {
            UiValue::Length(length) => Self::Length(*length),
            UiValue::F64(number) if f64::from(*number as f32) == *number => {
                Self::Scalar(*number as f32)
            }
            UiValue::I64(code) => {
                Self::Operator(Operator::TABLE.get(usize::try_from(*code).ok()?)?.1)
            }
            _ => return None,
        })
    }

    fn encode(self) -> UiValue {
        match self {
            Self::Length(length) => UiValue::Length(length),
            Self::Scalar(value) => UiValue::F64(f64::from(value)),
            Self::Operator(operator) => UiValue::I64(operator as i64),
        }
    }

    fn arity(self) -> usize {
        match self {
            Self::Operator(operator) => operator.arity(),
            _ => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
#[repr(u8)]
/// Arithmetic on lengths and scalar factors, in operand order.
pub enum Operator {
    /// Sum.
    Add = 0,
    /// Difference.
    Subtract = 1,
    /// Product with a scalar.
    Multiply = 2,
    /// Division by a scalar.
    Divide = 3,
    /// Unary minus.
    Negate = 4,
    /// Lesser value.
    Min = 5,
    /// Greater value.
    Max = 6,
    /// Lower bound, preferred value, upper bound.
    Clamp = 7,
}

impl Operator {
    const TABLE: [(&str, Self); 8] = [
        ("+", Self::Add),
        ("-", Self::Subtract),
        ("*", Self::Multiply),
        ("/", Self::Divide),
        ("negate", Self::Negate),
        ("min", Self::Min),
        ("max", Self::Max),
        ("clamp", Self::Clamp),
    ];

    fn named(name: &str) -> Option<Self> {
        Self::TABLE
            .iter()
            .find_map(|&(key, op)| (key == name).then_some(op))
    }

    /// Number of input values consumed by this operator.
    pub fn arity(self) -> usize {
        match self {
            Self::Negate => 1,
            Self::Clamp => 3,
            _ => 2,
        }
    }

    fn precedence(self) -> u8 {
        match self {
            Self::Add | Self::Subtract => 1,
            Self::Multiply | Self::Divide => 2,
            Self::Negate => 3,
            _ => 4,
        }
    }

    fn result(self, operands: &[Dimension]) -> Option<Dimension> {
        use Dimension::Scalar;
        use Operator::*;
        Some(match (self, operands) {
            (Negate, [value]) => *value,
            (Add | Subtract | Min | Max, [left, right]) if left == right => *left,
            (Multiply, [Scalar, value]) | (Multiply | Divide, [value, Scalar]) => *value,
            (Clamp, [lower, value, upper]) if lower == value && value == upper => *value,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dimension {
    Scalar,
    Length,
}

fn expression_cells(value: &UiValue) -> Option<&[UiValue]> {
    let [
        UiValue::Length(Length::Calc(CalcId(EXPRESSION_TAG))),
        ops @ ..,
    ] = value.as_list()?
    else {
        return None;
    };
    Some(ops)
}

fn expression_ops(value: &UiValue) -> Option<impl ExactSizeIterator<Item = Option<Op>> + '_> {
    let ops = expression_cells(value)?;
    (2..=MAX_OPS)
        .contains(&ops.len())
        .then(|| ops.iter().map(Op::decode))
}

fn decode_expression(value: &UiValue) -> Option<(Ops, ProgramInfo)> {
    let ops = expression_ops(value)?.collect::<Option<Ops>>()?;
    let info = inspect(ops.iter().copied().map(Some))?;
    (info.result == Dimension::Length).then_some((ops, info))
}

struct ProgramInfo {
    result: Dimension,
    units: UnitFlags,
    percent: bool,
}

fn inspect(ops: impl Iterator<Item = Option<Op>>) -> Option<ProgramInfo> {
    let mut stack = [Dimension::Scalar; MAX_OPS];
    let mut depth = 0_usize;
    let mut units = UnitFlags::empty();
    let mut percent = false;
    for op in ops {
        let result = match op? {
            Op::Length(length) if length.is_finite() => {
                match length {
                    Length::Px(_) => {}
                    Length::Percent(_) => percent = true,
                    Length::Rem(_) => units |= UnitFlags::ROOT_FONT,
                    Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => {
                        units |= UnitFlags::VIEWPORT;
                    }
                    _ => return None,
                }
                Dimension::Length
            }
            Op::Scalar(value) if value.is_finite() => Dimension::Scalar,
            Op::Operator(operator) => {
                let start = depth.checked_sub(operator.arity())?;
                let result = operator.result(&stack[start..depth])?;
                depth = start;
                result
            }
            _ => return None,
        };
        *stack.get_mut(depth)? = result;
        depth += 1;
    }
    (depth == 1).then_some(ProgramInfo {
        result: stack[0],
        units,
        percent,
    })
}

fn parse_ops(text: &str) -> Option<Ops> {
    let text = text.trim();
    let function = ["calc(", "min(", "max(", "clamp("]
        .iter()
        .any(|prefix| text.starts_with(prefix));
    let mut parser = Parser {
        rest: text,
        ops: Ops::new(),
    };
    parser.expression(0, 0)?;
    (parser.rest.trim().is_empty() && (function || parser.ops.len() > 1)).then_some(parser.ops)
}

impl Expression {
    fn resolve(&self, table: &CalcLengths, viewport: ViewportMetrics, basis: f32) -> f32 {
        resolve_ops(&table.ops[self.ops.clone()], viewport, basis, self.min_wins)
            .unwrap_or_default()
    }
}

fn resolve_ops(ops: &[Op], viewport: ViewportMetrics, basis: f32, min_wins: bool) -> Option<f32> {
    evaluate(ops.iter().copied(), viewport, basis, min_wins)
}

fn evaluate(
    ops: impl Iterator<Item = Op>,
    viewport: ViewportMetrics,
    basis: f32,
    min_wins: bool,
) -> Option<f32> {
    use Operator::*;
    let [width, height] = viewport.size;
    // Keep percentage dependence local to each operand. A percentage in the
    // preferred value cannot make an inverted pair of fixed bounds valid.
    let mut stack = SmallVec::<[(f32, bool); MAX_OPS]>::new();
    for op in ops {
        let mut relative = matches!(op, Op::Length(Length::Percent(_)));
        let value = match op {
            Op::Length(length) => match length {
                Length::Px(value) => value,
                Length::Percent(part) => basis * (part / 100.0),
                Length::Rem(part) => viewport.root_font_size * part,
                Length::Vw(part) => width * (part / 100.0),
                Length::Vh(part) => height * (part / 100.0),
                Length::Vmin(part) => width.min(height) * (part / 100.0),
                Length::Vmax(part) => width.max(height) * (part / 100.0),
                _ => return None,
            },
            Op::Scalar(value) => value,
            Op::Operator(Negate) => {
                let (value, depends) = stack.pop()?;
                relative = depends;
                -value
            }
            Op::Operator(Clamp) => {
                let (upper, upper_relative) = stack.pop()?;
                let (preferred, preferred_relative) = stack.pop()?;
                let (lower, lower_relative) = stack.pop()?;
                if lower > upper && !(min_wins || lower_relative || upper_relative) {
                    return None;
                }
                relative = lower_relative || preferred_relative || upper_relative;
                // A relative maximum can cross the minimum as the basis changes.
                preferred.min(upper).max(lower)
            }
            Op::Operator(operator) => {
                let (right, right_relative) = stack.pop()?;
                let (left, left_relative) = stack.pop()?;
                relative = left_relative || right_relative;
                match operator {
                    Add => left + right,
                    Subtract => left - right,
                    Multiply => left * right,
                    Divide => left / right,
                    Min => left.min(right),
                    Max => left.max(right),
                    Negate | Clamp => unreachable!(),
                }
            }
        };
        if !value.is_finite() {
            return None;
        }
        stack.push((value, relative));
    }
    stack.pop().map(|(value, _)| value)
}

#[test]
fn only_percentage_bounds_can_cross_during_intrinsic_sizing() {
    let view = ViewportMetrics::new([200., 100.]);
    let resolve = |source, basis| resolve_ops(&parse_ops(source)?, view, basis, false);
    assert_eq!(resolve("clamp(50px, 25%, 20px)", 100.), None);
    let relative = "clamp(10px, 30px, min(50%, 40px))";
    assert_eq!(resolve(relative, 0.), Some(10.));
    assert_eq!(resolve(relative, 40.), Some(20.));
    assert_eq!(resolve(relative, 100.), Some(30.));
}

fn write_node(
    ops: &[Op],
    starts: &[usize],
    index: usize,
    precedence: u8,
    text: &mut String,
) -> fmt::Result {
    use Operator::*;
    let operator = match ops[index] {
        Op::Length(length) => {
            let (amount, unit) = match length {
                Length::Px(amount) => (amount, "px"),
                Length::Percent(amount) => (amount, "%"),
                Length::Rem(amount) => (amount, "rem"),
                Length::Vw(amount) => (amount, "vw"),
                Length::Vh(amount) => (amount, "vh"),
                Length::Vmin(amount) => (amount, "vmin"),
                Length::Vmax(amount) => (amount, "vmax"),
                _ => return Err(fmt::Error),
            };
            return write!(text, "{amount}{unit}");
        }
        Op::Scalar(value) => return write!(text, "{value}"),
        Op::Operator(operator) => operator,
    };
    let power = operator.precedence();
    let parens = power < precedence;
    if parens {
        text.push('(');
    }
    let name = Operator::TABLE[operator as usize].0;
    let last = index - 1;
    match operator {
        Negate => {
            text.push('-');
            write_node(ops, starts, last, power, text)?;
        }
        Add | Subtract | Multiply | Divide => {
            write_node(ops, starts, starts[last] - 1, power, text)?;
            write!(text, " {name} ")?;
            write_node(ops, starts, last, power + 1, text)?;
        }
        Min | Max | Clamp => {
            write!(text, "{name}(")?;
            let left = starts[last] - 1;
            if operator == Clamp {
                write_node(ops, starts, starts[left] - 1, 0, text)?;
                text.push_str(", ");
            }
            write_node(ops, starts, left, 0, text)?;
            text.push_str(", ");
            write_node(ops, starts, last, 0, text)?;
            text.push(')');
        }
    }
    if parens {
        text.push(')');
    }
    Ok(())
}

struct Parser<'a> {
    rest: &'a str,
    ops: Ops,
}

impl Parser<'_> {
    fn take(&mut self, prefix: &str) -> bool {
        self.rest = self.rest.trim_start();
        let Some(rest) = self.rest.strip_prefix(prefix) else {
            return false;
        };
        self.rest = rest;
        true
    }

    fn push(&mut self, op: Op) -> Option<()> {
        (self.ops.len() < MAX_OPS).then(|| self.ops.push(op))
    }

    fn expression(&mut self, depth: u8, precedence: u8) -> Option<()> {
        self.primary(depth)?;
        loop {
            let op = match self.rest.trim_start().as_bytes().first() {
                Some(b'+') => Operator::Add,
                Some(b'-') => Operator::Subtract,
                Some(b'*') => Operator::Multiply,
                Some(b'/') => Operator::Divide,
                _ => return Some(()),
            };
            let next = op.precedence();
            if next < precedence {
                return Some(());
            }
            self.rest = &self.rest.trim_start()[1..];
            self.expression(depth + 1, next + 1)?;
            self.push(Op::Operator(op))?;
        }
    }

    fn primary(&mut self, depth: u8) -> Option<()> {
        (depth < 32).then_some(())?;
        if self.take("+") {
            return self.primary(depth + 1);
        }
        if self.take("-") {
            self.primary(depth + 1)?;
            return self.push(Op::Operator(Operator::Negate));
        }
        if self.take("calc(") || self.take("(") {
            self.expression(depth + 1, 0)?;
            return self.take(")").then_some(());
        }
        for (prefix, op) in [
            ("min(", Operator::Min),
            ("max(", Operator::Max),
            ("clamp(", Operator::Clamp),
        ] {
            if !self.take(prefix) {
                continue;
            }
            self.expression(depth + 1, 0)?;
            if op == Operator::Clamp {
                for _ in 0..2 {
                    self.take(",").then_some(())?;
                    self.expression(depth + 1, 0)?;
                }
                self.push(Op::Operator(op))?;
            } else {
                while self.take(",") {
                    self.expression(depth + 1, 0)?;
                    self.push(Op::Operator(op))?;
                }
            }
            return self.take(")").then_some(());
        }
        let (number, unit, rest) = number_unit(self.rest)?;
        self.rest = rest;
        self.push(if unit.is_empty() {
            Op::Scalar(number)
        } else {
            Op::Length(numeric_length(number, unit)?)
        })
    }
}

pub(super) fn number_unit(text: &str) -> Option<(f32, &str, &str)> {
    let mut end = text
        .bytes()
        .take_while(|byte| byte.is_ascii_digit() || *byte == b'.')
        .count();
    if matches!(text.as_bytes().get(end), Some(b'e' | b'E')) {
        end += 1;
        if matches!(text.as_bytes().get(end), Some(b'+' | b'-')) {
            end += 1;
        }
        end += text[end..].bytes().take_while(u8::is_ascii_digit).count();
    }
    let number = text[..end]
        .parse::<f32>()
        .ok()
        .filter(|number| number.is_finite())?;
    let rest = &text[end..];
    let unit_end = rest
        .bytes()
        .take_while(|byte| byte.is_ascii_alphabetic() || *byte == b'%')
        .count();
    Some((number, &rest[..unit_end], &rest[unit_end..]))
}

pub(super) fn numeric_length(number: f32, unit: &str) -> Option<Length> {
    Some(match unit {
        "" | "px" => Length::Px(number),
        "%" => Length::Percent(number),
        "rem" => Length::Rem(number),
        "vw" => Length::Vw(number),
        "vh" => Length::Vh(number),
        "vmin" => Length::Vmin(number),
        "vmax" => Length::Vmax(number),
        _ => return None,
    })
}

#[cfg(all(test, target_pointer_width = "64"))]
#[test]
fn retained_style_size_budget() {
    assert!(size_of::<crate::NodeStyle>() <= 1840);
    assert!(size_of::<super::solve::LayoutNode>() <= 120);
    assert!(size_of::<CalcLengths>() <= 232);
    assert_eq!(size_of::<StyleCalcs>(), size_of::<usize>());
    assert!(
        size_of::<crate::NodeStyle>() <= 1664,
        "NodeStyle regressed to {} B",
        size_of::<crate::NodeStyle>()
    );
}

#[cfg(test)]
#[test]
fn editing_style_while_control_hidden_preserves_authored_display() {
    use super::Display;

    let mut tree = crate::UiTree::new();
    let root = tree.spawn(crate::NodeKind::Box, crate::NodeStyle::default());
    let initial = crate::NodeStyle {
        display: Display::Flex,
        ..Default::default()
    };
    let node = tree
        .spawn_child(root, crate::NodeKind::Box, initial)
        .unwrap();

    tree.set_control_hidden(node, true);
    assert!(!tree.is_available(node));
    assert_eq!(tree.style(node).unwrap().display, Display::Flex);
    assert_eq!(tree.effective_layout_display(node), Some(Display::None));

    tree.node_mut(node)
        .unwrap()
        .edit_style(|style| {
            style.width = Length::Percent(100.0);
        })
        .unwrap();
    assert!(!tree.is_available(node));
    assert_eq!(tree.style(node).unwrap().display, Display::Flex);
    assert_eq!(tree.effective_layout_display(node), Some(Display::None));

    tree.set_control_hidden(node, false);
    assert!(tree.is_available(node));
    assert_eq!(tree.style(node).unwrap().display, Display::Flex);
    assert_eq!(tree.effective_layout_display(node), Some(Display::Flex));
}
