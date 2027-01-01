use std::cell::Cell;

use taffy::geometry::Line as SolverLine;
use taffy::prelude::{TaffyFitContent, TaffyGridLine};
use taffy::style::{
    GenericRepetition, GridPlacement as SolverPlacement, GridTemplateComponent,
    GridTemplateRepetition, LengthPercentage, MaxTrackSizingFunction, MinTrackSizingFunction,
    TrackSizingFunction,
};

use crate::{UiValue, tree::style::GridStyle};

use super::{CalcLengths, Length, LengthContext, Line, calc::numeric_length};

/// Axis on which a masonry container defines grid tracks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum GridLanesDirection {
    /// Prefer columns unless only rows were specified.
    #[default]
    Normal,
    /// Lay out rows and stack horizontally.
    Row,
    /// Lay out columns and stack vertically.
    Column,
}

impl GridLanesDirection {
    pub(super) const fn to_solver(self) -> taffy::GridLanesDirection {
        match self {
            Self::Normal => taffy::GridLanesDirection::Normal,
            Self::Row => taffy::GridLanesDirection::Row,
            Self::Column => taffy::GridLanesDirection::Column,
        }
    }
}

/// How far a lane can trail the shortest lane and still tie for placement.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FitTolerance {
    /// Resolve percentages against the grid-axis content box.
    Length(Length),
    /// Always follow the placement cursor.
    Infinite,
}

impl Default for FitTolerance {
    fn default() -> Self {
        Self::Length(Length::Px(0.0))
    }
}

impl FitTolerance {
    pub(super) fn resolve(self, context: LengthContext<'_>) -> taffy::FitTolerance {
        match self {
            Self::Length(length) => taffy::FitTolerance(
                length.to_taffy_non_negative(context, LengthPercentage::length(0.0)),
            ),
            Self::Infinite => taffy::FitTolerance::INFINITE,
        }
    }
}

/// Repetition of a group of explicit grid tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepetitionCount {
    /// Repeat a fixed number of times.
    Count(u16),
    /// Fill the available space with as many tracks as fit.
    AutoFill,
    /// Fill the available space, collapsing unoccupied repeated tracks.
    AutoFit,
}

impl RepetitionCount {
    fn to_solver(self) -> taffy::style::RepetitionCount {
        match self {
            Self::Count(count) => taffy::style::RepetitionCount::Count(count),
            Self::AutoFill => taffy::style::RepetitionCount::AutoFill,
            Self::AutoFit => taffy::style::RepetitionCount::AutoFit,
        }
    }
}

/// A grid item's placement at one end of an axis.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum GridPlacement<S = String> {
    /// Use automatic placement.
    #[default]
    Auto,
    /// One-based line number. Negative indices count back from the end.
    Line(i16),
    /// Choose the given occurrence of a named line.
    NamedLine(S, i16),
    /// Span the given number of tracks.
    Span(u16),
    /// Span to the given occurrence of a named line.
    NamedSpan(S, u16),
}

impl<S> GridPlacement<S> {
    /// Places the item at a one-based grid line.
    pub const fn from_line_index(index: i16) -> Self {
        Self::Line(index)
    }
}

impl<S> Line<GridPlacement<S>> {
    /// Starts at a one-based grid line with an automatic end.
    pub const fn from_line_index(index: i16) -> Self {
        Self {
            start: GridPlacement::Line(index),
            end: GridPlacement::Auto,
        }
    }
}

impl Line<GridPlacement<String>> {
    pub(super) fn to_taffy(&self) -> SolverLine<SolverPlacement<String>> {
        let placement = |source: &GridPlacement<String>| match source {
            GridPlacement::Auto => SolverPlacement::Auto,
            GridPlacement::Line(index) => SolverPlacement::from_line_index(*index),
            GridPlacement::NamedLine(name, index) => {
                SolverPlacement::NamedLine(name.clone(), *index)
            }
            GridPlacement::Span(count) => SolverPlacement::Span(*count),
            GridPlacement::NamedSpan(name, count) => {
                SolverPlacement::NamedSpan(name.clone(), *count)
            }
        };
        SolverLine {
            start: placement(&self.start),
            end: placement(&self.end),
        }
    }
}

const AUTHORED_TRACK_LIMIT: usize = 1024;
const EXPLICIT_TRACK_LIMIT: usize = 64;

/// Smallest size of a grid track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridMin {
    /// Resolves a fixed, relative, or automatic minimum.
    Length(Length),
    /// Uses the content's smallest intrinsic contribution.
    MinContent,
    /// Uses the content's largest intrinsic contribution.
    MaxContent,
}

/// Largest size of a grid track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridMax {
    /// Resolves a fixed, relative, or automatic maximum.
    Length(Length),
    /// Takes a weighted fraction of remaining track space.
    Fraction(f32),
    /// Caps the track at its min-content contribution.
    MinContent,
    /// Caps the track at its max-content contribution.
    MaxContent,
    /// Fits max-content up to a limit, with an automatic minimum.
    FitContent(Length),
}

/// A single column or row's sizing rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TrackSize {
    pub(crate) min: GridMin,
    pub(crate) max: GridMax,
}

impl TrackSize {
    /// Pairs the minimum and maximum grid track sizing functions.
    pub const fn new(min: GridMin, max: GridMax) -> Self {
        Self { min, max }
    }

    /// Minimum sizing function for the track.
    pub const fn min(&self) -> GridMin {
        self.min
    }

    /// Maximum sizing function for the track.
    pub const fn max(&self) -> GridMax {
        self.max
    }
}

/// One size or a repeated sequence in a grid template.
#[derive(Debug, Clone, PartialEq)]
pub enum GridTrack {
    /// A single track with its own minimum and maximum.
    Single(TrackSize),
    /// Repeats a group of track sizes and grid line names.
    Repeat {
        /// Explicit count or automatic repetition rule.
        count: RepetitionCount,
        /// Track sizes in one repetition, in template order.
        tracks: Vec<TrackSize>,
        /// Names for all boundaries of the repeated group, including its first and last lines.
        line_names: Vec<Vec<String>>,
    },
}

impl GridTrack {
    /// Creates a track using the same length for its minimum and maximum.
    pub const fn length(length: Length) -> Self {
        Self::Single(TrackSize {
            min: GridMin::Length(length),
            max: GridMax::Length(length),
        })
    }

    /// Creates a track with an automatic minimum and a fractional maximum.
    pub const fn fr(weight: f32) -> Self {
        Self::Single(TrackSize {
            min: GridMin::Length(Length::Auto),
            max: GridMax::Fraction(weight),
        })
    }

    pub(super) fn resolve(
        &self,
        context: LengthContext<'_>,
        explicit_grid: bool,
    ) -> GridTemplateComponent<String> {
        match self {
            Self::Single(track) => {
                GridTemplateComponent::Single(track.resolve(context, explicit_grid))
            }
            Self::Repeat {
                count,
                tracks,
                line_names,
            } => GridTemplateComponent::Repeat(GridTemplateRepetition {
                count: count.to_solver(),
                tracks: tracks
                    .iter()
                    .map(|track| track.resolve(context, explicit_grid))
                    .collect(),
                line_names: repeat_line_names(line_names, tracks.len()).to_vec(),
            }),
        }
    }

    fn matches_resolved(
        &self,
        previous: &TemplateTrack,
        context: LengthContext<'_>,
        explicit_grid: bool,
    ) -> bool {
        let resolve = |&size: &TrackSize| Track::from(size.resolve(context, explicit_grid));
        match (self, previous) {
            (Self::Single(size), TemplateTrack::Single(previous)) => resolve(size) == *previous,
            (
                Self::Repeat {
                    count,
                    tracks,
                    line_names,
                },
                TemplateTrack::Repeat(previous),
            ) => {
                let mut names = previous.lines_names();
                count.to_solver() == previous.count
                    && tracks
                        .iter()
                        .map(resolve)
                        .eq(previous.tracks.iter().copied())
                    && repeat_line_names(line_names, tracks.len())
                        .iter()
                        .all(|line| names.next().is_some_and(|previous| previous.eq(line)))
                    && names.next().is_none()
            }
            _ => false,
        }
    }

    pub(crate) fn track_sizes(&self) -> &[TrackSize] {
        match self {
            Self::Single(track) => std::slice::from_ref(track),
            Self::Repeat { tracks, .. } => tracks,
        }
    }

    fn admitted_track_count(&self, lanes: bool) -> Option<usize> {
        match self {
            Self::Single(_) => Some(1),
            Self::Repeat {
                tracks,
                count: RepetitionCount::Count(count),
                ..
            } => tracks
                .len()
                .checked_mul(usize::from(*count))
                .filter(|count| *count > 0),
            Self::Repeat { tracks, .. } => (!tracks.is_empty()
                && tracks
                    .iter()
                    .copied()
                    .all(|track| track.has_positive_repeat_bound() || lanes && track.intrinsic()))
            .then_some(tracks.len()),
        }
    }
}

fn repeat_line_names(names: &[Vec<String>], tracks: usize) -> &[Vec<String>] {
    if names.len() == tracks + 1 {
        names
    } else {
        &[]
    }
}

pub(super) fn tracks_match(
    authored: &GridStyle,
    previous: &GridTracks,
    context: LengthContext<'_>,
    explicit_grid: bool,
    lanes: bool,
) -> bool {
    let template_matches = |tracks: &[GridTrack], previous: &[TemplateTrack]| {
        let mut previous = previous.iter();
        admitted_grid_tracks(tracks, explicit_grid, lanes).all(|track| {
            previous
                .next()
                .is_some_and(|resolved| track.matches_resolved(resolved, context, explicit_grid))
        }) && previous.next().is_none()
    };
    let resolve = |&track: &TrackSize| Track::from(track.resolve(context, explicit_grid));
    // Resolve against the current LengthContext while comparing. This both
    // notices viewport-relative changes and records units for the next sync.
    template_matches(&authored.grid_template_rows, &previous.rows)
        && template_matches(&authored.grid_template_columns, &previous.columns)
        && authored
            .grid_auto_rows
            .iter()
            .map(resolve)
            .eq(previous.auto_rows.iter().copied())
        && authored
            .grid_auto_columns
            .iter()
            .map(resolve)
            .eq(previous.auto_columns.iter().copied())
}

impl TrackSize {
    fn intrinsic(self) -> bool {
        let intrinsic = |length| {
            matches!(
                length,
                Length::Auto | Length::MinContent | Length::MaxContent
            )
        };
        let min = match self.min {
            GridMin::Length(length) => intrinsic(length),
            _ => true,
        };
        min && match self.max {
            GridMax::Length(length) => intrinsic(length),
            GridMax::Fraction(_) => false,
            _ => true,
        }
    }

    fn has_positive_repeat_bound(self) -> bool {
        let positive = |length| match length {
            Length::Px(value)
            | Length::Percent(value)
            | Length::Vw(value)
            | Length::Vh(value)
            | Length::Vmin(value)
            | Length::Vmax(value)
            | Length::Rem(value) => value.is_finite() && value > 0.0,
            Length::SafeInset(_, offset) => offset.is_finite(),
            Length::Calc(_) => true,
            Length::Auto | Length::MinContent | Length::MaxContent => false,
        };
        matches!(self.min, GridMin::Length(length) if positive(length))
            || matches!(self.max, GridMax::Length(length) if positive(length))
    }

    fn explicit_grid_min(self) -> GridMin {
        match (self.min, self.max) {
            (GridMin::Length(Length::Auto), GridMax::Fraction(_)) => {
                GridMin::Length(Length::Px(0.0))
            }
            _ => self.min,
        }
    }

    pub(super) fn resolve(
        self,
        context: LengthContext<'_>,
        explicit_grid: bool,
    ) -> TrackSizingFunction {
        use GridMax as Max;
        use GridMin as Min;
        let min = match if explicit_grid {
            self.explicit_grid_min()
        } else {
            self.min
        } {
            Min::Length(value) => MinTrackSizingFunction::from(value.dimension(context)),
            Min::MinContent => MinTrackSizingFunction::min_content(),
            Min::MaxContent => MinTrackSizingFunction::max_content(),
        };
        let max = match self.max {
            Max::Length(value) => MaxTrackSizingFunction::from(value.dimension(context)),
            Max::Fraction(value) => {
                MaxTrackSizingFunction::fr(super::node::solver_length(value, true))
            }
            Max::MinContent => MaxTrackSizingFunction::min_content(),
            Max::MaxContent => MaxTrackSizingFunction::max_content(),
            Max::FitContent(value) => MaxTrackSizingFunction::fit_content(
                value.to_taffy_non_negative(context, LengthPercentage::length(0.0)),
            ),
        };
        TrackSizingFunction { min, max }
    }

    pub(crate) fn lengths(self) -> impl Iterator<Item = Length> {
        [
            match self.min {
                GridMin::Length(value) => Some(value),
                _ => None,
            },
            match self.max {
                GridMax::Length(value) | GridMax::FitContent(value) => Some(value),
                _ => None,
            },
        ]
        .into_iter()
        .flatten()
    }
}

pub(super) fn admitted_grid_tracks(
    tracks: &[GridTrack],
    explicit_grid: bool,
    lanes: bool,
) -> impl Iterator<Item = &GridTrack> {
    let mut remaining = EXPLICIT_TRACK_LIMIT;
    tracks
        .iter()
        .filter_map(move |track| {
            let count = if explicit_grid {
                track.admitted_track_count(lanes)?
            } else {
                0
            };
            Some((track, count))
        })
        .map_while(move |(track, count)| {
            // Invalid dynamic entries consume no space. A valid pattern that exceeds
            // the remaining budget ends the admitted prefix.
            remaining = remaining.checked_sub(count)?;
            Some(track)
        })
}

pub(crate) fn parse_grid_tracks(
    value: &UiValue,
    calcs: &mut CalcLengths,
) -> Option<Vec<GridTrack>> {
    if *value == UiValue::Null {
        return Some(Vec::new());
    }
    if let Some(text) = value.as_str() {
        if text.trim() == "none" {
            return Some(Vec::new());
        }
        let mut remaining = AUTHORED_TRACK_LIMIT;
        let mut auto_repeat = false;
        grid_terms(text)
            .map(|term| grid_track(term, &mut remaining, &mut auto_repeat, calcs))
            .collect()
    } else {
        Some(vec![GridTrack::length(value.length()?)])
    }
}

pub(crate) fn parse_auto_tracks(
    value: &UiValue,
    calcs: &mut CalcLengths,
) -> Option<Vec<TrackSize>> {
    parse_grid_tracks(value, calcs)?
        .into_iter()
        .map(|track| match track {
            GridTrack::Single(size) => Some(size),
            GridTrack::Repeat { .. } => None,
        })
        .collect()
}

pub(crate) fn parse_grid_placement(value: &UiValue) -> Option<Line<GridPlacement<String>>> {
    let placement = |text: &str| {
        let mut terms = text.split_whitespace();
        let item = match terms.next()? {
            "auto" => GridPlacement::Auto,
            "span" => GridPlacement::Span(
                terms
                    .next()?
                    .parse::<u16>()
                    .ok()
                    .filter(|span| (1..=1024).contains(span))?,
            ),
            line => {
                let line = line
                    .parse::<i16>()
                    .ok()
                    .filter(|line| *line != 0 && line.unsigned_abs() <= 1024)?;
                GridPlacement::from_line_index(line)
            }
        };
        terms.next().is_none().then_some(item)
    };
    if let Some(text) = value.as_str() {
        let (start, end) = text.split_once('/').unwrap_or((text, "auto"));
        return Some(Line {
            start: placement(start)?,
            end: placement(end)?,
        });
    }
    let line = i16::try_from(value.as_i64()?).ok()?;
    (line != 0 && line.unsigned_abs() <= 1024).then(|| Line::from_line_index(line))
}

fn grid_terms(text: &str) -> impl Iterator<Item = &str> {
    let mut depth = 0_usize;
    text.split(move |ch: char| match ch {
        '(' => {
            depth += 1;
            false
        }
        ')' => {
            depth = depth.saturating_sub(1);
            false
        }
        _ => depth == 0 && ch.is_ascii_whitespace(),
    })
    .filter(|term| !term.is_empty())
}

fn grid_track(
    term: &str,
    remaining: &mut usize,
    auto_repeat: &mut bool,
    calcs: &mut CalcLengths,
) -> Option<GridTrack> {
    if let Some(args) = grid_function(term, "repeat") {
        let (count, tracks) = args.split_once(',')?;
        let count = match count.trim() {
            "auto-fill" => RepetitionCount::AutoFill,
            "auto-fit" => RepetitionCount::AutoFit,
            count => RepetitionCount::Count(count.parse::<u16>().ok().filter(|count| *count > 0)?),
        };
        let count_size = match count {
            RepetitionCount::Count(count) => usize::from(count),
            _ if !std::mem::replace(auto_repeat, true) => 1,
            _ => return None,
        };
        let mut sizes = Vec::new();
        for term in grid_terms(tracks) {
            *remaining = remaining.checked_sub(count_size)?;
            let size = track_size(term, calcs)?;
            if !matches!(count, RepetitionCount::Count(_))
                && !matches!(size.min, GridMin::Length(value) if value != Length::Auto)
                && !matches!(size.max, GridMax::Length(value) if value != Length::Auto)
            {
                return None;
            }
            sizes.push(size);
        }
        return (!sizes.is_empty()).then_some(GridTrack::Repeat {
            count,
            tracks: sizes,
            line_names: Vec::new(),
        });
    }
    *remaining = remaining.checked_sub(1)?;
    track_size(term, calcs).map(GridTrack::Single)
}

fn grid_function<'a>(term: &'a str, name: &str) -> Option<&'a str> {
    term.strip_prefix(name)?
        .strip_prefix('(')?
        .strip_suffix(')')
}

fn track_size(term: &str, calcs: &mut CalcLengths) -> Option<TrackSize> {
    let automatic = GridMin::Length(Length::Auto);
    if let Some(args) = grid_function(term, "minmax") {
        let (min, max) = top_level_comma(args)?;
        return Some(TrackSize {
            min: minimum(track_breadth(min.trim(), calcs)?)?,
            max: track_breadth(max.trim(), calcs)?,
        });
    }
    let max = if let Some(arg) = grid_function(term, "fit-content") {
        GridMax::FitContent(track_length(arg.trim(), calcs)?)
    } else {
        track_breadth(term, calcs)?
    };
    Some(TrackSize {
        min: minimum(max).unwrap_or(automatic),
        max,
    })
}

fn top_level_comma(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0_usize;
    let index = text.find(|ch| match ch {
        '(' => {
            depth += 1;
            false
        }
        ')' => {
            depth = depth.saturating_sub(1);
            false
        }
        ',' => depth == 0,
        _ => false,
    })?;
    Some((&text[..index], &text[index + 1..]))
}

fn minimum(max: GridMax) -> Option<GridMin> {
    Some(match max {
        GridMax::Length(value) => GridMin::Length(value),
        GridMax::MinContent => GridMin::MinContent,
        GridMax::MaxContent => GridMin::MaxContent,
        GridMax::Fraction(_) | GridMax::FitContent(_) => return None,
    })
}

fn track_breadth(term: &str, calcs: &mut CalcLengths) -> Option<GridMax> {
    Some(match term {
        "auto" => GridMax::Length(Length::Auto),
        "min-content" => GridMax::MinContent,
        "max-content" => GridMax::MaxContent,
        _ if let Some(weight) = term.strip_suffix("fr") => GridMax::Fraction(track_number(weight)?),
        _ => GridMax::Length(track_length(term, calcs)?),
    })
}

fn track_length(term: &str, calcs: &mut CalcLengths) -> Option<Length> {
    if let Some(length) = calcs.parse(term) {
        return Some(length);
    }
    let split = term
        .find(|ch: char| !matches!(ch, '0'..='9' | '+' | '-' | '.' | 'e' | 'E'))
        .unwrap_or(term.len());
    let (number, unit) = term.split_at(split);
    let number = track_number(number)?;
    numeric_length(number, unit)
}

fn track_number(text: &str) -> Option<f32> {
    text.parse::<f32>()
        .ok()
        .filter(|number| number.is_finite() && *number >= 0.0)
}

// The trait borrows either the retained explicit template or one static cell track.
const fn solver_cell_track(track: TrackSize) -> [TemplateTrack; 1] {
    let min = match track.min {
        GridMin::Length(Length::Px(value)) => Some(value),
        _ => None,
    };
    let max = match track.max {
        GridMax::Fraction(value) => Some(value),
        _ => None,
    };
    [TemplateTrack::Single(Track::cell(min, max))]
}

fn cell_template(track: &'static [TrackSize]) -> &'static [TemplateTrack] {
    use crate::runtime::{
        AUTO_TRACK_SLICE, CLAMPED_FIT_TRACK_SLICE, FR1_TRACK_SLICE, MINMAX_ZERO_FR1_TRACK_SLICE,
    };
    const HUG: &[TemplateTrack] = &solver_cell_track(AUTO_TRACK_SLICE[0]);
    const CAPPED_HUG: &[TemplateTrack] = &solver_cell_track(CLAMPED_FIT_TRACK_SLICE[0]);
    const FLEX: &[TemplateTrack] = &solver_cell_track(FR1_TRACK_SLICE[0]);
    const ZERO_MIN_FLEX: &[TemplateTrack] = &solver_cell_track(MINMAX_ZERO_FR1_TRACK_SLICE[0]);
    if track == AUTO_TRACK_SLICE {
        HUG
    } else if track == FR1_TRACK_SLICE {
        FLEX
    } else if track == MINMAX_ZERO_FR1_TRACK_SLICE {
        ZERO_MIN_FLEX
    } else {
        CAPPED_HUG
    }
}

use super::solve::style::{
    ContainerStyle, GridTracks, LengthData, Repetition, SolverStyle, TemplateTrack, Track,
};
use taffy::{
    CoreStyle, GridContainerStyle, LayoutInput, Point, Size, SizingMode,
    style::{
        BoxGenerationMode, CalcHandle, Dimension, GenericGridTemplateComponent, GridTemplateArea,
        LengthPercentageAuto, RepetitionCount as SolverCount,
    },
    util::{MaybeMath, MaybeResolve, ResolveOrZero},
};

#[derive(Clone, Copy, Default)]
pub(super) enum RepeatBudget {
    #[default]
    Native,
    Count(u16),
    FitCountBound(f32),
}

pub(super) fn lanes_axis(style: &SolverStyle) -> usize {
    match style.grid_lanes_direction {
        taffy::GridLanesDirection::Row => 1,
        taffy::GridLanesDirection::Column => 0,
        taffy::GridLanesDirection::Normal => usize::from(
            style
                .grid
                .as_ref()
                .is_some_and(|grid| grid.columns.is_empty() && !grid.rows.is_empty()),
        ),
    }
}

#[derive(Clone, Copy)]
pub(super) struct IntrinsicProbe {
    pub(super) axis: usize,
    pub(super) area: Size<Option<f32>>,
    gap: f32,
    uniform: bool,
}

impl IntrinsicProbe {
    pub(super) fn contribution(&self, extent: f32, margin: f32, span: u16) -> f32 {
        // A heterogeneous span can put all of its extra space into another
        // track. Only unit spans give a lower bound for every pattern slot.
        if span > 1 && !self.uniform {
            return 1.;
        }
        let span = f32::from(span.max(1));
        ((extent + margin - (span - 1.) * self.gap) / span).max(1.)
    }
}

pub(super) fn repeat_budgets(
    style: &ContainerStyle<'_>,
    input: LayoutInput,
    intrinsic_floor: Option<f32>,
    calc: impl Fn(CalcHandle, f32) -> f32,
) -> ([RepeatBudget; 2], Option<IntrinsicProbe>) {
    let mut budgets = [RepeatBudget::Native; 2];
    let Some(grid) = &style.grid else {
        return (budgets, None);
    };
    let lanes = style.display == taffy::Display::GridLanes;
    let active = lanes_axis(style);
    let templates = [&grid.columns, &grid.rows];
    let has_auto = |track: &TemplateTrack| {
        matches!(track, TemplateTrack::Repeat(repeat)
        if !matches!(repeat.count, SolverCount::Count(_)))
    };
    if !templates.iter().any(|tracks| tracks.iter().any(has_auto)) {
        return (budgets, None);
    }
    let ratio = style.aspect_ratio;
    let max = style
        .max_size()
        .maybe_resolve(input.parent_size, &calc)
        .maybe_apply_aspect_ratio(ratio);
    let min = style
        .min_size()
        .maybe_resolve(input.parent_size, &calc)
        .maybe_apply_aspect_ratio(ratio);
    let preferred = if input.sizing_mode == SizingMode::InherentSize {
        style
            .size()
            .maybe_resolve(input.parent_size, &calc)
            .maybe_apply_aspect_ratio(ratio)
    } else {
        Size::NONE
    };
    let padding_border = style
        .padding()
        .resolve_or_zero(input.parent_size.width, &calc)
        + style
            .border()
            .resolve_or_zero(input.parent_size.width, &calc);
    let gutters = Size {
        width: style.overflow.y,
        height: style.overflow.x,
    }
    .map(|overflow| {
        if overflow == taffy::Overflow::Scroll {
            style.scrollbar_width
        } else {
            0.0
        }
    });
    let mut inset = padding_border;
    inset.bottom += gutters.height;
    match style.direction {
        taffy::Direction::Ltr => inset.right += gutters.width,
        taffy::Direction::Rtl => inset.left += gutters.width,
    }
    let outer = input
        .known_dimensions
        .or(preferred)
        .maybe_clamp(min, max)
        .maybe_max(padding_border.sum_axes());
    let upper = outer.or(max);
    let inner = upper
        .or(min)
        .maybe_clamp(min, max)
        .maybe_max(padding_border.sum_axes())
        .maybe_sub(inset.sum_axes());
    let content = outer.maybe_sub(inset.sum_axes());
    let mut probe = None;
    for (axis, template) in templates.into_iter().enumerate() {
        if lanes && axis != active {
            continue;
        }
        let basis = [inner.width, inner.height][axis];
        let gap = [style.gap.width, style.gap.height][axis];
        budgets[axis] = axis_repeat_budget(
            template,
            lanes,
            basis,
            [upper.width, upper.height][axis].is_some(),
            gap.percentage(),
            intrinsic_floor,
            &calc,
        );
        if lanes
            && intrinsic_floor.is_none()
            && !matches!(budgets[axis], RepeatBudget::Native)
            && let Some(TemplateTrack::Repeat(repeat)) =
                template.iter().find(|track| has_auto(track))
            && repeat
                .tracks
                .iter()
                .any(|t| !t.materialize().has_fixed_component())
        {
            let mut area = content;
            if axis == 0 {
                area.width = None;
            } else {
                area.height = None;
            }
            probe = Some(IntrinsicProbe {
                axis,
                area,
                gap: gap.resolve_or_zero(basis, &calc),
                uniform: repeat.tracks.iter().all(|track| *track == repeat.tracks[0]),
            });
        }
    }
    (budgets, probe)
}

fn axis_repeat_budget(
    template: &[TemplateTrack],
    lanes: bool,
    inner: Option<f32>,
    use_upper_bound: bool,
    gap: LengthPercentage,
    intrinsic_floor: Option<f32>,
    calc: impl Fn(CalcHandle, f32) -> f32,
) -> RepeatBudget {
    let sizing = |track: &Track| track.materialize();
    let mut auto = None;
    let mut fixed_count = 0;
    let mut fixed_space = 0.0;
    let mut compatible = true;
    let basis = inner.filter(|size| size.is_finite());
    let bound = |track: TrackSizingFunction| {
        let min = track.min.definite_value(basis, &calc);
        let max = track.max.definite_value(basis, &calc);
        max.map(|max| min.map_or(max, |min| max.max(min)))
            .or(min)
            .unwrap_or(0.0)
    };
    for track in template {
        let (count, group) = match track {
            TemplateTrack::Single(track) => (1, std::slice::from_ref(track)),
            TemplateTrack::Repeat(repeat) => match repeat.count {
                SolverCount::Count(count) => (usize::from(count), repeat.tracks.as_slice()),
                SolverCount::AutoFill | SolverCount::AutoFit => {
                    compatible &= auto.replace(repeat).is_none();
                    (0, repeat.tracks.as_slice())
                }
            },
        };
        for track in group.iter().map(sizing) {
            if !track.has_fixed_component() {
                compatible &=
                    lanes && count == 0 && track.min.is_intrinsic() && track.max.is_intrinsic();
            }
        }
        fixed_count += count * group.len();
        if count != 0 && basis.is_some() {
            fixed_space += group.iter().map(sizing).map(bound).sum::<f32>() * count as f32;
        }
    }
    let Some(auto) = auto else {
        return RepeatBudget::Native;
    };
    if !compatible {
        // CSS auto-repeat requires fixed bounds throughout the template. Keep
        // the authored tracks and line names by using one copy of each pattern.
        return RepeatBudget::Count(1);
    }
    let Some(inner) = basis else {
        return RepeatBudget::Native;
    };
    let tracks = auto.tracks.as_slice();
    let limit = EXPLICIT_TRACK_LIMIT.saturating_sub(fixed_count) / tracks.len();
    let gap = gap.resolve_or_zero(basis, &calc);
    let first_gaps = gap * (fixed_count + tracks.len() - 1) as f32;
    let repeat_gaps = gap * tracks.len() as f32;
    // Match Taffy's f32 arithmetic at integer repetition boundaries.
    let count = |pattern: f32| {
        let first = fixed_space + pattern + first_gaps;
        if first > inner {
            return 1;
        }
        let extra = (inner - first) / (pattern + repeat_gaps);
        let extra = if use_upper_bound {
            extra.floor()
        } else {
            extra.ceil()
        };
        (extra as usize).saturating_add(1)
    };
    // Taffy floors each hypothetical intrinsic growth limit at 1px. Fixed
    // slots in a mixed pattern use their actual bound, even below 1px.
    let floor = intrinsic_floor
        .filter(|value| value.is_finite())
        .unwrap_or(1.);
    let pattern = tracks
        .iter()
        .map(sizing)
        .map(|track| {
            if track.has_fixed_component() {
                bound(track)
            } else {
                floor
                    .min(
                        track
                            .max
                            .fit_content_limit(basis, &calc)
                            .unwrap_or(f32::INFINITY),
                    )
                    .max(1.)
            }
        })
        .sum();
    if count(pattern) <= limit {
        return RepeatBudget::Native;
    }
    if auto.count == SolverCount::AutoFill {
        return RepeatBudget::Count(limit as u16);
    }

    // Taffy uses the track bounds for both counting and sizing. During counting
    // only, use a uniform bound that admits at most the remaining budget.
    let target_count = limit as f64 + if use_upper_bound { 0.5 } else { -0.5 };
    let available =
        f64::from(inner) - f64::from(fixed_space) - f64::from(gap) * (fixed_count as f64 - 1.0);
    let estimate = (available / (target_count * tracks.len() as f64) - f64::from(gap))
        .clamp(0.0, f64::from(f32::MAX)) as f32;
    let fits = |size| count(std::iter::repeat_n(size, tracks.len()).sum()) <= limit;
    if fits(estimate) {
        return RepeatBudget::FitCountBound(estimate);
    }
    // A large fixed prefix can round away part of the computed bound. Search
    // the remaining positive f32 values using the same count as the solver.
    let (mut low, mut high) = (estimate.abs().to_bits(), f32::MAX.to_bits());
    while high - low > 1 {
        let middle = low + (high - low) / 2;
        if fits(f32::from_bits(middle)) {
            high = middle;
        } else {
            low = middle;
        }
    }
    RepeatBudget::FitCountBound(f32::from_bits(high))
}

pub(super) struct GridStyleRef<'a> {
    pub(super) style: ContainerStyle<'a>,
    pub(super) cell: Option<[&'static [TrackSize]; 2]>,
    pub(super) budgets: [RepeatBudget; 2],
    pub(super) tracks_counted: Cell<bool>,
}

impl CoreStyle for GridStyleRef<'_> {
    type CustomIdent = String;

    fn box_generation_mode(&self) -> BoxGenerationMode {
        self.style.box_generation_mode()
    }
    fn direction(&self) -> taffy::Direction {
        self.style.direction
    }
    fn overflow(&self) -> Point<taffy::Overflow> {
        self.style.overflow
    }
    fn scrollbar_width(&self) -> f32 {
        self.style.scrollbar_width
    }
    fn position(&self) -> taffy::Position {
        self.style.position
    }
    fn inset(&self) -> taffy::Rect<LengthPercentageAuto> {
        self.style.inset()
    }
    fn size(&self) -> Size<Dimension> {
        self.style.size()
    }
    fn min_size(&self) -> Size<LengthPercentageAuto> {
        self.style.min_size()
    }
    fn max_size(&self) -> Size<LengthPercentageAuto> {
        self.style.max_size()
    }
    fn aspect_ratio(&self) -> Option<f32> {
        self.style.aspect_ratio
    }
    fn margin(&self) -> taffy::Rect<LengthPercentageAuto> {
        self.style.margin()
    }
    fn padding(&self) -> taffy::Rect<LengthPercentage> {
        self.style.padding()
    }
    fn border(&self) -> taffy::Rect<LengthPercentage> {
        self.style.border()
    }
    fn contain(&self) -> taffy::style::Contain {
        self.style.contain
    }
}

type TrackIter<'a> = std::iter::Map<std::slice::Iter<'a, Track>, fn(&Track) -> TrackSizingFunction>;

#[derive(Clone)]
pub(super) struct TemplateIter<'a> {
    tracks: std::slice::Iter<'a, TemplateTrack>,
    budget: RepeatBudget,
}

impl<'a> Iterator for TemplateIter<'a> {
    type Item = GenericGridTemplateComponent<String, BudgetedRepeat<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(match self.tracks.next()? {
            TemplateTrack::Single(track) => {
                GenericGridTemplateComponent::Single(track.materialize())
            }
            TemplateTrack::Repeat(repeat) => GenericGridTemplateComponent::Repeat(BudgetedRepeat {
                repeat,
                budget: if matches!(repeat.count, SolverCount::Count(_)) {
                    RepeatBudget::Native
                } else {
                    self.budget
                },
            }),
        })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.tracks.size_hint()
    }
}

impl ExactSizeIterator for TemplateIter<'_> {}

#[derive(Clone, Copy)]
pub(super) struct BudgetedRepeat<'a> {
    repeat: &'a Repetition,
    budget: RepeatBudget,
}

#[derive(Clone)]
pub(super) struct RepeatedTracks<'a> {
    tracks: std::slice::Iter<'a, Track>,
    count_bound: Option<f32>,
}

impl Iterator for RepeatedTracks<'_> {
    type Item = TrackSizingFunction;

    fn next(&mut self) -> Option<Self::Item> {
        let track = self.tracks.next()?;
        Some(self.count_bound.map_or_else(
            || track.materialize(),
            |bound| TrackSizingFunction {
                min: MinTrackSizingFunction::length(bound),
                max: MaxTrackSizingFunction::length(bound),
            },
        ))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.tracks.size_hint()
    }
}

impl ExactSizeIterator for RepeatedTracks<'_> {}

impl<'r> GenericRepetition for BudgetedRepeat<'r> {
    type CustomIdent = String;
    type RepetitionTrackList<'a>
        = RepeatedTracks<'a>
    where
        Self: 'a;
    type TemplateLineNames<'a>
        = <&'r Repetition as GenericRepetition>::TemplateLineNames<'a>
    where
        Self: 'a;

    fn count(&self) -> SolverCount {
        match self.budget {
            RepeatBudget::Count(count) => SolverCount::Count(count),
            _ => self.repeat.count,
        }
    }

    fn tracks(&self) -> Self::RepetitionTrackList<'_> {
        RepeatedTracks {
            tracks: self.repeat.tracks.iter(),
            count_bound: match self.budget {
                RepeatBudget::FitCountBound(bound) => Some(bound),
                _ => None,
            },
        }
    }

    fn lines_names(&self) -> Self::TemplateLineNames<'_> {
        self.repeat.lines_names()
    }
}

impl GridContainerStyle for GridStyleRef<'_> {
    type Repetition<'a>
        = BudgetedRepeat<'a>
    where
        Self: 'a;
    type TemplateTrackList<'a>
        = TemplateIter<'a>
    where
        Self: 'a;
    type AutoTrackList<'a>
        = TrackIter<'a>
    where
        Self: 'a;
    type TemplateLineNames<'a>
        = <&'a Repetition as taffy::style::GenericRepetition>::TemplateLineNames<'a>
    where
        Self: 'a;
    type GridTemplateAreas<'a>
        = std::iter::Empty<GridTemplateArea<String>>
    where
        Self: 'a;

    fn grid_template_rows(&self) -> Option<Self::TemplateTrackList<'_>> {
        let tracks = self.cell.map_or_else(
            || {
                self.style
                    .grid
                    .as_ref()
                    .map_or(&[][..], |grid| grid.rows.as_slice())
            },
            |cell| cell_template(cell[1]),
        );
        Some(TemplateIter {
            tracks: tracks.iter(),
            budget: self.repeat_budget(1),
        })
    }
    fn grid_template_columns(&self) -> Option<Self::TemplateTrackList<'_>> {
        let tracks = self.cell.map_or_else(
            || {
                self.style
                    .grid
                    .as_ref()
                    .map_or(&[][..], |grid| grid.columns.as_slice())
            },
            |cell| cell_template(cell[0]),
        );
        Some(TemplateIter {
            tracks: tracks.iter(),
            budget: self.repeat_budget(0),
        })
    }
    fn grid_auto_rows(&self) -> Self::AutoTrackList<'_> {
        self.style
            .grid
            .as_ref()
            .map_or(&[][..], |grid| &grid.auto_rows)
            .iter()
            .map(Track::materialize)
    }
    fn grid_auto_columns(&self) -> Self::AutoTrackList<'_> {
        self.style
            .grid
            .as_ref()
            .map_or(&[][..], |grid| &grid.auto_columns)
            .iter()
            .map(Track::materialize)
    }
    fn grid_template_areas(&self) -> Option<Self::GridTemplateAreas<'_>> {
        None
    }
    fn grid_template_column_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        None
    }
    fn grid_template_row_names(&self) -> Option<Self::TemplateLineNames<'_>> {
        None
    }
    fn grid_lanes_direction(&self) -> taffy::GridLanesDirection {
        self.style.grid_lanes_direction
    }
    fn fit_tolerance(&self) -> taffy::FitTolerance {
        taffy::FitTolerance(self.style.fit_tolerance.percentage())
    }
    fn grid_auto_flow(&self) -> taffy::GridAutoFlow {
        // Grid reads flow after counting. Lanes reads it after direction
        // detection, immediately before counting the single active template.
        self.tracks_counted
            .set(self.style.display != taffy::Display::GridLanes);
        self.style.grid_auto_flow
    }
    fn gap(&self) -> Size<LengthPercentage> {
        self.style.gap.map(LengthData::percentage)
    }
    fn align_content(&self) -> taffy::AlignContent {
        self.style.align_content
    }
    fn justify_content(&self) -> taffy::JustifyContent {
        self.style.justify_content
    }
    fn align_items(&self) -> taffy::AlignItems {
        self.style.align_items
    }
    fn justify_items(&self) -> taffy::JustifyItems {
        self.style.justify_items
    }
}

impl GridStyleRef<'_> {
    fn repeat_budget(&self, axis: usize) -> RepeatBudget {
        // A bounded intrinsic repeat also counts as fixed on this first read.
        // Name resolution and track initialization must see the authored AutoFit.
        let counted = if self.style.display == taffy::Display::GridLanes {
            self.tracks_counted.replace(true)
        } else {
            self.tracks_counted.get()
        };
        match self.budgets[axis] {
            RepeatBudget::FitCountBound(_) if counted => RepeatBudget::Native,
            budget => budget,
        }
    }
}

// Fully automatic, unit-span children fill a bounded explicit template without implicit tracks.
pub(super) fn auto_placement_fits(style: &SolverStyle, count: usize) -> bool {
    let track_count = |tracks: &[TemplateTrack]| {
        tracks
            .iter()
            .map(|track| match track {
                TemplateTrack::Single(_) => 1,
                TemplateTrack::Repeat(repeat) => match repeat.count {
                    taffy::style::RepetitionCount::Count(count) => {
                        repeat.tracks.len() * usize::from(count)
                    }
                    _ => 0,
                },
            })
            .sum::<usize>()
    };
    style
        .grid
        .as_ref()
        .is_some_and(|grid| count <= track_count(&grid.columns) * track_count(&grid.rows))
}

// A percentage basis is extrinsic when all tracks the child can occupy are extrinsic.
pub(super) fn supplied_axes(
    styles: &crate::tree::style::StyleColumns,
    parent: crate::NodeId,
    child: crate::NodeId,
    axes: [bool; 2],
    auto_fits: bool,
    lanes: bool,
) -> [bool; 2] {
    let Some(grid) = styles.grid_style(parent) else {
        return [false; 2];
    };
    // Raw display grids retain the native automatic minimum of a fractional
    // track. Only the topology projection (and lanes) replaces it with zero.
    let explicit = lanes || styles.flags[parent].topology == Some(super::ContainerTopology::Grid);
    let definite = |tracks: &[GridTrack], placement: Option<&Line<GridPlacement<String>>>| {
        let line = |line: &GridPlacement<String>| match line {
            GridPlacement::Line(index) if *index > 0 => Some(*index as usize - 1),
            _ => None,
        };
        let span = |length| usize::from(length).max(1);
        let bounds = match placement {
            None
            | Some(Line {
                start: GridPlacement::Auto,
                end: GridPlacement::Auto,
            }) if auto_fits => None,
            Some(placement) => Some(match (line(&placement.start), line(&placement.end)) {
                (Some(start), Some(end)) => {
                    (start.min(end), start.max(end).max(start.min(end) + 1))
                }
                (Some(start), None) => (
                    start,
                    start
                        + match placement.end {
                            GridPlacement::Span(n) => span(n),
                            _ => 1,
                        },
                ),
                (None, Some(end)) => {
                    let span = match placement.start {
                        GridPlacement::Span(n) => span(n),
                        _ => 1,
                    };
                    let Some(start) = end.checked_sub(span) else {
                        return false;
                    };
                    (start, end)
                }
                _ => return false,
            }),
            None => return false,
        };
        let (start, end) = bounds.unwrap_or((0, usize::MAX));
        let is_length = |length: Length| {
            !matches!(
                length,
                Length::Auto | Length::MinContent | Length::MaxContent
            )
        };
        let mut offset = 0;
        for entry in admitted_grid_tracks(tracks, explicit, lanes) {
            let (sizes, count) = match entry {
                GridTrack::Single(size) => (core::slice::from_ref(size), 1),
                GridTrack::Repeat {
                    tracks,
                    count: RepetitionCount::Count(count),
                    ..
                } => (tracks.as_slice(), usize::from(*count)),
                // An automatic placement can land on any pattern slot. A
                // single copy suffices to check every possible sizing rule.
                GridTrack::Repeat { tracks, .. } if lanes && bounds.is_none() => {
                    (tracks.as_slice(), 1)
                }
                GridTrack::Repeat { .. } => return false,
            };
            let limit = offset + sizes.len() * count;
            if !(start.max(offset)..end.min(limit)).all(|index| {
                sizes
                    .get((index - offset) % sizes.len())
                    .is_some_and(|track| {
                        let min = if explicit {
                            track.explicit_grid_min()
                        } else {
                            track.min
                        };
                        matches!(min, GridMin::Length(length) if is_length(length))
                            && match track.max {
                                GridMax::Length(length) => is_length(length),
                                GridMax::Fraction(_) => true,
                                _ => false,
                            }
                    })
            }) {
                return false;
            }
            if limit >= end {
                return true;
            }
            offset = limit;
        }
        bounds.is_none() && offset > 0
    };
    [
        axes[0] && definite(&grid.grid_template_columns, styles.grid_column(child)),
        axes[1] && definite(&grid.grid_template_rows, styles.grid_row(child)),
    ]
}
