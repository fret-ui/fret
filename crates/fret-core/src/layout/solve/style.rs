//! Pointer-free storage for the subset of Taffy styles produced by the retained tree.

use std::{slice, sync::Arc};

use taffy::geometry::{Line, Point, Rect, Size};
use taffy::prelude::{Style as TaffyStyle, TaffyFitContent};
use taffy::style::{
    AlignContent, AlignItems, AlignSelf, BoxGenerationMode, CalcHandle, CompactLength, Contain,
    Dimension, Direction, Display, FlexDirection, FlexWrap, GenericRepetition, GridAutoFlow,
    GridPlacement, GridTemplateComponent, LengthPercentage, LengthPercentageAuto,
    MaxTrackSizingFunction, OofItemStyle, Overflow, Position, RepetitionCount, TrackSizingFunction,
};
use taffy::{CoreStyle, FlexboxContainerStyle, FlexboxItemStyle, GridItemStyle};
use taffy::{MaybeResolve, ResolveOrZero};

/// Stores either a scalar tag and float bits or two integer indices (node and calc).
/// The bottom three bits distinguish indexed lengths from scalar values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::layout) struct LengthData(u64);

impl LengthData {
    fn tag(self) -> usize {
        if self.0 & 1 == 0 {
            self.0 as usize & 7
        } else {
            self.0 as usize & 255
        }
    }

    fn scalar(self) -> f32 {
        f32::from_bits((self.0 >> 32) as u32)
    }

    fn handle(self) -> CalcHandle {
        CalcHandle::from_bits(self.0 & !7)
    }

    pub(in crate::layout) fn is_auto(self) -> bool {
        self.tag() == CompactLength::AUTO_TAG
    }

    pub(in crate::layout) fn uses_percentage(self) -> bool {
        self.tag() & CompactLength::PERCENTAGE_BIT != 0
    }

    pub(in crate::layout) fn into_option(self) -> Option<f32> {
        (self.tag() == CompactLength::LENGTH_TAG).then(|| self.scalar())
    }

    pub(in crate::layout) fn dimension(self) -> Dimension {
        match self.tag() {
            CompactLength::LENGTH_TAG => Dimension::length(self.scalar()),
            CompactLength::PERCENT_TAG => Dimension::percent(self.scalar()),
            CompactLength::CALC_TAG => Dimension::calc(self.handle()),
            CompactLength::MIN_CONTENT_TAG => Dimension::min_content(),
            CompactLength::MAX_CONTENT_TAG => Dimension::max_content(),
            _ => Dimension::auto(),
        }
    }

    pub(in crate::layout) fn percentage(self) -> LengthPercentage {
        match self.tag() {
            CompactLength::PERCENT_TAG => LengthPercentage::percent(self.scalar()),
            CompactLength::CALC_TAG => LengthPercentage::calc(self.handle()),
            _ => LengthPercentage::length(self.scalar()),
        }
    }

    pub(in crate::layout) fn percentage_auto(self) -> LengthPercentageAuto {
        if self.is_auto() {
            LengthPercentageAuto::auto()
        } else {
            self.percentage().into()
        }
    }

    pub(in crate::layout) fn maybe_resolve(
        self,
        basis: Option<f32>,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> Option<f32> {
        self.dimension().maybe_resolve(basis, calc)
    }

    pub(in crate::layout) fn resolve_or_zero(
        self,
        basis: Option<f32>,
        calc: impl Fn(CalcHandle, f32) -> f32,
    ) -> f32 {
        self.percentage_auto().resolve_or_zero(basis, calc)
    }
}

impl From<CompactLength> for LengthData {
    fn from(value: CompactLength) -> Self {
        let tag = value.tag() as u64;
        if value.has_calc() {
            Self(value.calc_value().to_bits() | tag)
        } else {
            Self((u64::from(value.value().to_bits()) << 32) | tag)
        }
    }
}

macro_rules! length_conversion {
    ($($ty:ty),+ $(,)?) => {$ (
        impl From<$ty> for LengthData {
            fn from(value: $ty) -> Self { value.into_raw().into() }
        }
    )+ };
}
length_conversion!(Dimension, LengthPercentage, LengthPercentageAuto);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::layout) struct Track(LengthData, LengthData);

impl From<TrackSizingFunction> for Track {
    fn from(track: TrackSizingFunction) -> Self {
        Self(track.min.into_raw().into(), track.max.into_raw().into())
    }
}

impl Track {
    pub(in crate::layout) const fn cell(min: Option<f32>, max: Option<f32>) -> Self {
        let auto = LengthData(CompactLength::AUTO_TAG as u64);
        let min = match min {
            Some(px) => {
                LengthData(((px.to_bits() as u64) << 32) | CompactLength::LENGTH_TAG as u64)
            }
            None => auto,
        };
        let max = match max {
            Some(fr) => LengthData(((fr.to_bits() as u64) << 32) | CompactLength::FR_TAG as u64),
            None => auto,
        };
        Self(min, max)
    }

    pub(in crate::layout) fn materialize(&self) -> TrackSizingFunction {
        let max = self.1;
        TrackSizingFunction {
            min: self.0.dimension().into(),
            max: match max.tag() {
                CompactLength::FR_TAG => MaxTrackSizingFunction::fr(max.scalar()),
                CompactLength::FIT_CONTENT_PX_TAG => {
                    MaxTrackSizingFunction::fit_content(LengthPercentage::length(max.scalar()))
                }
                CompactLength::FIT_CONTENT_PERCENT_TAG => {
                    MaxTrackSizingFunction::fit_content(LengthPercentage::percent(max.scalar()))
                }
                CompactLength::FIT_CONTENT_CALC_TAG => {
                    MaxTrackSizingFunction::fit_content_calc(max.handle())
                }
                _ => max.dimension().into(),
            },
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::layout) enum TemplateTrack {
    Single(Track),
    Repeat(Repetition),
}

impl From<GridTemplateComponent<String>> for TemplateTrack {
    fn from(track: GridTemplateComponent<String>) -> Self {
        match track {
            GridTemplateComponent::Single(track) => Self::Single(track.into()),
            GridTemplateComponent::Repeat(repeat) => Self::Repeat(Repetition {
                count: repeat.count,
                tracks: repeat.tracks.into_iter().map(Track::from).collect(),
                line_names: repeat.line_names,
            }),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::layout) struct Repetition {
    pub(in crate::layout) count: RepetitionCount,
    pub(in crate::layout) tracks: Vec<Track>,
    line_names: Vec<Vec<String>>,
}

impl GenericRepetition for &Repetition {
    type CustomIdent = String;
    type RepetitionTrackList<'a>
        = std::iter::Map<slice::Iter<'a, Track>, fn(&Track) -> TrackSizingFunction>
    where
        Self: 'a;
    type TemplateLineNames<'a>
        = std::iter::Map<slice::Iter<'a, Vec<String>>, fn(&Vec<String>) -> slice::Iter<'_, String>>
    where
        Self: 'a;

    fn count(&self) -> RepetitionCount {
        self.count
    }
    fn track_count(&self) -> u16 {
        u16::try_from(self.tracks.len()).unwrap_or(u16::MAX)
    }
    fn tracks(&self) -> Self::RepetitionTrackList<'_> {
        self.tracks.iter().map(Track::materialize)
    }
    fn lines_names(&self) -> Self::TemplateLineNames<'_> {
        self.line_names.iter().map(|names| names.iter())
    }
}

#[derive(Debug, PartialEq)]
pub(in crate::layout) struct GridTracks {
    pub(in crate::layout) rows: Vec<TemplateTrack>,
    pub(in crate::layout) columns: Vec<TemplateTrack>,
    pub(in crate::layout) auto_rows: Vec<Track>,
    pub(in crate::layout) auto_columns: Vec<Track>,
}

/// Borrow the live solver style, overriding only padding while arranging children.
/// The parent still reads the unmodified item, even when the style is interned.
#[derive(Clone, Copy)]
pub(in crate::layout) struct ContainerStyle<'a> {
    pub(in crate::layout) style: &'a SolverStyle,
    pub(in crate::layout) padding: &'a Rect<LengthData>,
}

impl std::ops::Deref for ContainerStyle<'_> {
    type Target = SolverStyle;

    fn deref(&self) -> &Self::Target {
        self.style
    }
}

macro_rules! core_style {
    ($style:ty, $($field:ident: $shape:ident => $output:ty, $convert:ident),+) => {
        impl CoreStyle for $style {
            type CustomIdent = String;

            fn box_generation_mode(&self) -> BoxGenerationMode {
                if self.display == Display::None { BoxGenerationMode::None } else { BoxGenerationMode::Normal }
            }
            fn direction(&self) -> Direction { self.direction }
            fn overflow(&self) -> Point<Overflow> { self.overflow }
            fn scrollbar_width(&self) -> f32 { self.scrollbar_width }
            fn position(&self) -> Position { self.position }
            fn aspect_ratio(&self) -> Option<f32> { self.aspect_ratio }
            fn contain(&self) -> Contain { self.contain }
            $(fn $field(&self) -> $shape<$output> { self.$field.map(LengthData::$convert) })+
        }
    };
}

macro_rules! retained_style {
    (scalars { $($scalar:ident: $ty:ty),+ $(,)? }
     lengths { $($field:ident: $shape:ident => $output:ty, $convert:ident),+ $(,)? }) => {
        #[derive(Clone, Debug, PartialEq)]
        pub(in crate::layout) struct SolverStyle {
            $(pub(in crate::layout) $scalar: $ty,)+
            $(pub(in crate::layout) $field: $shape<LengthData>,)+
            pub(in crate::layout) proofs: StyleProofs,
            pub(in crate::layout) flex_basis: LengthData,
            pub(in crate::layout) fit_tolerance: LengthData,
            pub(in crate::layout) gap: Size<LengthData>,
            pub(in crate::layout) grid: Option<Arc<GridTracks>>,
            pub(in crate::layout) grid_row: Line<GridPlacement<String>>,
            pub(in crate::layout) grid_column: Line<GridPlacement<String>>,
        }

        impl From<TaffyStyle> for SolverStyle {
            fn from(style: TaffyStyle) -> Self {
                let has_tracks = !style.grid_template_rows.is_empty() || !style.grid_template_columns.is_empty()
                    || !style.grid_auto_rows.is_empty() || !style.grid_auto_columns.is_empty();
                let mut resolved = Self {
                    proofs: StyleProofs::default(),
                    $($scalar: style.$scalar,)+
                    $($field: style.$field.map(LengthData::from),)+
                    flex_basis: style.flex_basis.into(),
                    fit_tolerance: style.fit_tolerance.into_length_percentage().into(),
                    gap: style.gap.map(LengthData::from),
                    grid: has_tracks.then(|| Arc::new(GridTracks {
                        rows: style.grid_template_rows.into_iter().map(TemplateTrack::from).collect(),
                        columns: style.grid_template_columns.into_iter().map(TemplateTrack::from).collect(),
                        auto_rows: style.grid_auto_rows.into_iter().map(Track::from).collect(),
                        auto_columns: style.grid_auto_columns.into_iter().map(Track::from).collect(),
                    })),
                    grid_row: style.grid_row,
                    grid_column: style.grid_column,
                };
                resolved.refresh_proofs();
                resolved
            }
        }

        core_style!(SolverStyle, $($field: $shape => $output, $convert),+);
        core_style!(ContainerStyle<'_>, $($field: $shape => $output, $convert),+);
    };
}

retained_style! {
    scalars {
        display: Display,
        direction: Direction,
        overflow: Point<Overflow>,
        scrollbar_width: f32,
        contain: Contain,
        position: Position,
        aspect_ratio: Option<f32>,
        align_items: AlignItems,
        align_self: Option<AlignSelf>,
        justify_items: AlignItems,
        justify_self: Option<AlignSelf>,
        align_content: AlignContent,
        justify_content: AlignContent,
        flex_direction: FlexDirection,
        flex_wrap: FlexWrap,
        flex_line_count: u16,
        grid_lanes_direction: taffy::GridLanesDirection,
        flex_grow: f32,
        flex_shrink: f32,
        grid_auto_flow: GridAutoFlow,
    }
    lengths {
        inset: Rect => LengthPercentageAuto, percentage_auto,
        size: Size => Dimension, dimension,
        min_size: Size => LengthPercentageAuto, percentage_auto,
        max_size: Size => LengthPercentageAuto, percentage_auto,
        margin: Rect => LengthPercentageAuto, percentage_auto,
        padding: Rect => LengthPercentage, percentage,
        border: Rect => LengthPercentage, percentage,
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::layout) struct StyleProofs {
    pub(super) dependencies: super::LayoutFlags,
    pub(super) fixed: bool,
    pub(super) simple_child: bool,
    pub(super) simple_container: bool,
    pub(super) zero_insets: bool,
    pub(super) zero_margin: bool,
    pub(in crate::layout) stable_band_insets: bool,
    pub(super) auto: [bool; 2],
    percent: [bool; 2],
    pub(in crate::layout) constraints: Option<crate::layout::node::BorderBoxConstraints>,
}

impl SolverStyle {
    pub(super) fn stable_row_column(&self) -> bool {
        self.proofs.stable_band_insets
            && self.margin.left.into_option().is_some()
            && self.margin.right.into_option().is_some()
            && !self.proofs.dependencies.intersects(
                super::LayoutFlags::PARENT_WIDTH
                    | super::LayoutFlags::PARENT_HEIGHT
                    | super::LayoutFlags::BASELINE,
            )
            && !self.flex_basis.uses_percentage()
            && (self.flex_basis.into_option().is_some() || self.size.width.into_option().is_some())
            && (self.flex_grow > 0. || self.size.width.into_option().is_some())
    }

    pub(super) fn axis_uses_percentage(&self, axis: usize) -> bool {
        self.proofs.percent[axis]
    }

    // Mutable popup, reveal, split and gutter projections call this before
    // publication. Authored interned styles never change after construction.
    pub(super) fn refresh_proofs(&mut self) {
        use super::LayoutFlags as Flags;
        let percent = std::array::from_fn(|axis| {
            [self.size, self.min_size, self.max_size]
                .into_iter()
                .any(|size| (if axis == 0 { size.width } else { size.height }).uses_percentage())
        });
        let edges = |e: Rect<LengthData>| [e.left, e.right, e.top, e.bottom];
        let insets = edges(self.padding).into_iter().chain(edges(self.border));
        let zero = |n: LengthData| n.into_option() == Some(0.);
        let mut dependencies = Flags::empty();
        dependencies.set(
            Flags::PARENT_WIDTH,
            percent[0] || insets.clone().any(LengthData::uses_percentage),
        );
        dependencies.set(Flags::PARENT_HEIGHT, percent[1]);
        dependencies.set(
            Flags::BASELINE,
            self.display != Display::None
                && (self.align_items == AlignItems::BASELINE
                    || self.align_self == Some(AlignSelf::BASELINE)
                    || self.justify_items == AlignItems::BASELINE
                    || self.justify_self == Some(AlignSelf::BASELINE)),
        );
        let dims = [self.size.width, self.size.height];
        let simple = self.aspect_ratio.is_none()
            && dims
                .into_iter()
                .chain([self.flex_basis])
                .all(|v| !v.dimension().is_sizing_keyword())
            && (self.scrollbar_width == 0.
                || self.overflow.x != Overflow::Scroll && self.overflow.y != Overflow::Scroll);
        self.proofs = StyleProofs {
            dependencies,
            percent,
            fixed: dims
                .into_iter()
                .all(|n| n.into_option().is_some_and(f32::is_finite)),
            auto: dims.map(LengthData::is_auto),
            // Percent block margins and all padding/border percentages resolve
            // against inline size. A fixed outer rect alone cannot prove these.
            stable_band_insets: self.aspect_ratio.is_none()
                && !percent[1]
                && insets
                    .clone()
                    .chain([self.margin.top, self.margin.bottom])
                    .all(|v| v.into_option().is_some()),
            zero_insets: insets.into_iter().all(zero),
            zero_margin: edges(self.margin).into_iter().all(zero),
            simple_child: simple
                && self.display != Display::None
                && self.position == Position::Relative
                && self
                    .align_self
                    .is_none_or(super::single_line::supported_align)
                && edges(self.margin).into_iter().all(|n| !n.is_auto())
                && edges(self.inset).into_iter().all(LengthData::is_auto),
            simple_container: simple
                && self.flex_wrap == FlexWrap::NoWrap
                && matches!(
                    self.flex_direction,
                    FlexDirection::Row | FlexDirection::Column
                )
                && super::single_line::supported_align(self.align_items)
                && matches!(
                    self.align_content,
                    AlignContent::NORMAL
                        | AlignContent::STRETCH
                        | AlignContent::START
                        | AlignContent::FLEX_START
                )
                && matches!(
                    self.justify_content,
                    AlignContent::NORMAL
                        | AlignContent::START
                        | AlignContent::FLEX_START
                        | AlignContent::END
                        | AlignContent::FLEX_END
                        | AlignContent::CENTER
                        | AlignContent::SPACE_BETWEEN
                ),
            constraints: (!dependencies.intersects(Flags::PARENT_WIDTH | Flags::PARENT_HEIGHT))
                .then(|| {
                    crate::layout::node::BorderBoxConstraints::derive(self, Size::NONE, |_, _| {
                        unreachable!("relative constraint")
                    })
                }),
        };
    }
}

impl Default for SolverStyle {
    fn default() -> Self {
        TaffyStyle::DEFAULT.into()
    }
}

impl FlexboxContainerStyle for ContainerStyle<'_> {
    fn flex_direction(&self) -> FlexDirection {
        self.flex_direction
    }
    fn flex_wrap(&self) -> FlexWrap {
        self.flex_wrap
    }
    fn flex_line_count(&self) -> u16 {
        self.flex_line_count
    }
    fn gap(&self) -> Size<LengthPercentage> {
        self.gap.map(LengthData::percentage)
    }
    fn align_content(&self) -> AlignContent {
        self.align_content
    }
    fn align_items(&self) -> AlignItems {
        self.align_items
    }
    fn justify_content(&self) -> AlignContent {
        self.justify_content
    }
}

impl FlexboxItemStyle for SolverStyle {
    fn flex_basis(&self) -> Dimension {
        self.flex_basis.dimension()
    }
    fn flex_grow(&self) -> f32 {
        self.flex_grow
    }
    fn flex_shrink(&self) -> f32 {
        self.flex_shrink
    }
    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self
    }
}

impl GridItemStyle for SolverStyle {
    fn grid_row(&self) -> Line<GridPlacement<String>> {
        self.grid_row.clone()
    }
    fn grid_column(&self) -> Line<GridPlacement<String>> {
        self.grid_column.clone()
    }
    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self
    }
    fn justify_self(&self) -> Option<AlignSelf> {
        self.justify_self
    }
}

impl OofItemStyle for SolverStyle {
    fn grid_row(&self) -> Line<GridPlacement<String>> {
        self.grid_row.clone()
    }
    fn grid_column(&self) -> Line<GridPlacement<String>> {
        self.grid_column.clone()
    }
    fn align_self(&self) -> Option<AlignSelf> {
        self.align_self
    }
    fn justify_self(&self) -> Option<AlignSelf> {
        self.justify_self
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::{node::BorderBoxConstraints, solve::LayoutFlags};

    #[test]
    fn proofs_match_dynamic_constraints_across_box_and_flex_styles() {
        for display in [Display::Flex, Display::Grid, Display::None] {
            for bits in 0..128 {
                let mut raw = TaffyStyle::DEFAULT;
                raw.display = display;
                raw.position = Position::Relative;
                raw.size.width = if bits & 1 == 0 {
                    Dimension::length(80.)
                } else {
                    Dimension::percent(0.5)
                };
                raw.size.height = Dimension::length(40.);
                if bits & 2 != 0 {
                    raw.max_size.height = LengthPercentageAuto::percent(0.75);
                }
                if bits & 4 != 0 {
                    raw.padding.bottom = LengthPercentage::percent(0.125);
                }
                if bits & 8 != 0 {
                    raw.border.left = LengthPercentage::percent(0.25);
                }
                if bits & 16 != 0 {
                    raw.align_self = Some(AlignSelf::BASELINE);
                }
                if bits & 32 != 0 {
                    raw.aspect_ratio = Some(1.5);
                }
                if bits & 64 != 0 {
                    raw.margin.top = LengthPercentageAuto::auto();
                }
                let s = SolverStyle::from(raw);
                let flags = s.proofs.dependencies;
                assert_eq!(flags.contains(LayoutFlags::PARENT_WIDTH), bits & 13 != 0);
                assert_eq!(flags.contains(LayoutFlags::PARENT_HEIGHT), bits & 2 != 0);
                assert_eq!(
                    flags.contains(LayoutFlags::BASELINE),
                    display != Display::None && bits & 16 != 0
                );
                assert_eq!(s.proofs.fixed, bits & 1 == 0);
                assert_eq!(s.proofs.zero_insets, bits & 12 == 0);
                assert_eq!(s.proofs.zero_margin, bits & 64 == 0);
                assert_eq!(
                    s.proofs.simple_child,
                    display != Display::None && bits & 112 == 0
                );
                assert_eq!(s.proofs.constraints.is_some(), bits & 15 == 0);
                for parent in [
                    Size::NONE,
                    Size {
                        width: Some(333.5),
                        height: Some(122.),
                    },
                ] {
                    let derived = BorderBoxConstraints::derive(&s, parent, |_, _| unreachable!());
                    if let Some(cached) = s.proofs.constraints {
                        assert_eq!(cached, derived);
                    }
                }
            }
        }
    }
}
