//! Shared, immutable SVG path data for monochrome icons.

use std::{
    borrow::Cow,
    hash::{DefaultHasher, Hash, Hasher},
    sync::{Arc, atomic::AtomicU64},
};

use crate::{PixelSnap, Rect, TextureFit, draw_list::next_id};

static NEXT_ICON: AtomicU64 = AtomicU64::new(0);
const MIRRORED_X_ID_BIT: u64 = 1 << 63;

/// Process-unique identity of an immutable icon mask. Clones share an identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct IconId(u64);

/// Compact identity of previously built mask geometry, without its path payload.
#[derive(Debug, Clone, Copy)]
pub struct IconMaskIdentity {
    id: IconId,
    fingerprint: u64,
}

/// Shape at each end of an open stroked subpath.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StrokeLineCap {
    /// Ends the stroke at the subpath endpoint.
    Butt,
    /// Adds a semicircular cap of the stroke radius.
    #[default]
    Round,
    /// Extends the stroke by half its width past the endpoint.
    Square,
}

/// Shape at the intersection of two stroked segments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StrokeLineJoin {
    /// Extends the stroke edges to their intersection, subject to the miter limit.
    Miter,
    /// Rounds the outside of the corner.
    #[default]
    Round,
    /// Connects the outside stroke edges with a straight bevel.
    Bevel,
}

impl StrokeLineJoin {
    /// Maximum miter length as a multiple of the stroke radius.
    pub const MITER_LIMIT: f32 = 4.0;
}

/// Coordinate space in which a stroked icon path's width is interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StrokeScaleMode {
    /// Interpret stroke width in the icon's SVG `viewBox` units, scaling proportionally
    /// with the fitted icon bounds.
    #[default]
    ViewBox,
    /// Interpret stroke width in destination logical pixels (`vector-effect="non-scaling-stroke"`),
    /// keeping stroke thickness independent of the `viewBox`-to-bounds scale.
    NonScaling,
}

/// How to paint one path in the icon's view box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum IconStyle {
    /// Fill using the nonzero winding rule.
    Fill,
    /// Fill using the even-odd rule.
    EvenOddFill,
    /// Stroke the path, with caps, joins, and coordinate space specified on the path.
    Stroke {
        /// Full stroke width in the path's [`StrokeScaleMode`] units.
        width: f32,
    },
}

/// SVG `d` data and its paint style. Each path contributes to the same tinted mask.
#[derive(Debug, Clone, PartialEq)]
pub struct IconPath {
    pub(crate) data: Cow<'static, str>,
    pub(crate) style: IconStyle,
    pub(crate) line_cap: StrokeLineCap,
    pub(crate) line_join: StrokeLineJoin,
    pub(crate) stroke_scale_mode: StrokeScaleMode,
}

impl IconPath {
    /// Updates paint parameters without copying the path commands.
    pub fn set_paint(
        &mut self,
        style: IconStyle,
        line_cap: StrokeLineCap,
        line_join: StrokeLineJoin,
    ) {
        self.style = style;
        self.line_cap = line_cap;
        self.line_join = line_join;
        if !matches!(style, IconStyle::Stroke { .. }) {
            self.stroke_scale_mode = StrokeScaleMode::ViewBox;
        }
    }

    /// Updates how this path's stroke width scales relative to the view box.
    pub fn set_stroke_scale_mode(&mut self, mode: StrokeScaleMode) {
        self.stroke_scale_mode = mode;
    }

    /// SVG path commands from the `d` attribute.
    pub fn data(&self) -> &str {
        &self.data
    }

    /// Fill or stroke operation for these commands.
    pub const fn style(&self) -> IconStyle {
        self.style
    }

    /// Cap shape at the ends of open stroked subpaths.
    pub const fn line_cap(&self) -> StrokeLineCap {
        self.line_cap
    }

    /// Join shape where stroked segments meet.
    pub const fn line_join(&self) -> StrokeLineJoin {
        self.line_join
    }

    /// Coordinate space for this path's stroke width.
    pub const fn stroke_scale_mode(&self) -> StrokeScaleMode {
        self.stroke_scale_mode
    }

    /// Creates a path with round caps, round joins, and view-box-scaled strokes.
    pub fn new(data: impl Into<Cow<'static, str>>, style: IconStyle) -> Self {
        Self {
            data: data.into(),
            style,
            line_cap: StrokeLineCap::Round,
            line_join: StrokeLineJoin::Round,
            stroke_scale_mode: StrokeScaleMode::ViewBox,
        }
    }

    /// Selects the cap and join for this path's stroke.
    #[must_use]
    pub fn with_stroke_style(mut self, line_cap: StrokeLineCap, line_join: StrokeLineJoin) -> Self {
        self.line_cap = line_cap;
        self.line_join = line_join;
        self
    }

    /// Selects whether this path's stroke width scales with the view box or stays in logical pixels.
    #[must_use]
    pub fn with_stroke_scale_mode(mut self, mode: StrokeScaleMode) -> Self {
        self.stroke_scale_mode = mode;
        self
    }

    /// Conservative stroke expansion on either axis, in the path's [`StrokeScaleMode`] units.
    #[must_use]
    pub fn stroke_outset(&self) -> f32 {
        let IconStyle::Stroke { width } = self.style else {
            return 0.0;
        };
        let extent = match (self.line_cap, self.line_join) {
            (_, StrokeLineJoin::Miter) => StrokeLineJoin::MITER_LIMIT,
            (StrokeLineCap::Square, _) => std::f32::consts::SQRT_2,
            _ => 1.0,
        };
        (positive_width(width) * 0.5 * extent).min(f32::MAX)
    }
}

#[derive(Debug)]
struct IconData {
    id: IconId,
    view_box: Rect,
    paths: Box<[IconPath]>,
    view_box_stroke_outset: f32,
    logical_stroke_outset: f32,
    fingerprint: u64,
}

/// A reusable monochrome icon with an SVG view box, defaulting to `0 0 24 24`.
/// Clone the icon to share its geometry and cached atlas mask across nodes and surfaces.
#[derive(Debug, Clone)]
pub struct Icon {
    data: Arc<IconData>,
    paint: PathPaint,
    mirrored_x: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
struct PathPaint {
    stroke_width: Option<f32>,
    stroke_scale_mode: StrokeScaleMode,
    even_odd_fill: bool,
    line_cap: StrokeLineCap,
    line_join: StrokeLineJoin,
    property_paths: bool,
}

impl PathPaint {
    fn style(self) -> IconStyle {
        if let Some(width) = self.stroke_width {
            IconStyle::Stroke { width }
        } else if self.even_odd_fill {
            IconStyle::EvenOddFill
        } else {
            IconStyle::Fill
        }
    }

    fn matches(self, path: &IconPath) -> bool {
        path.style == self.style()
            && (self.stroke_width.is_none()
                || (path.line_cap, path.line_join, path.stroke_scale_mode)
                    == (self.line_cap, self.line_join, self.stroke_scale_mode))
    }

    fn apply(self, path: &mut IconPath) {
        path.style = self.style();
        (path.line_cap, path.line_join, path.stroke_scale_mode) = if self.stroke_width.is_some() {
            (self.line_cap, self.line_join, self.stroke_scale_mode)
        } else {
            (
                StrokeLineCap::default(),
                StrokeLineJoin::default(),
                StrokeScaleMode::ViewBox,
            )
        };
    }
}

impl Icon {
    /// The default SVG view box, spanning `24×24` units from the origin.
    pub const DEFAULT_VIEW_BOX: Rect = Rect::new(0.0, 0.0, 24.0, 24.0);

    /// Creates a monochrome icon from paths in the default view box.
    pub fn new(paths: impl Into<Box<[IconPath]>>) -> Self {
        Self::new_with_mask_identity(paths, Self::DEFAULT_VIEW_BOX, None)
    }

    /// Builds a mask from retained source data and an optional previous identity.
    /// The view box, path data and raster paint styles must have the same geometry
    /// fingerprint to reuse that identity. Invalid view boxes use the default.
    pub fn new_with_mask_identity(
        paths: impl Into<Box<[IconPath]>>,
        view_box: Rect,
        previous: Option<IconMaskIdentity>,
    ) -> Self {
        let paths = paths.into();
        let mut paint = PathPaint::default();
        if let [path] = paths.as_ref() {
            paint = PathPaint {
                stroke_width: match path.style {
                    IconStyle::Stroke { width } => {
                        Some(if width.is_finite() { width } else { 0.0 })
                    }
                    _ => None,
                },
                stroke_scale_mode: if matches!(path.style, IconStyle::Stroke { .. }) {
                    path.stroke_scale_mode
                } else {
                    StrokeScaleMode::ViewBox
                },
                even_odd_fill: path.style == IconStyle::EvenOddFill,
                line_cap: path.line_cap,
                line_join: path.line_join,
                property_paths: false,
            };
        }
        let view_box = if valid_view_box(view_box) {
            view_box
        } else {
            Self::DEFAULT_VIEW_BOX
        };
        Self {
            data: Self::mask_data(paths, view_box, previous),
            paint,
            mirrored_x: false,
        }
    }

    /// Returns a copy of this icon mirrored horizontally across its view box.
    ///
    /// Mirroring toggles the horizontal reflection state and produces a stable
    /// cache identity without flipping polygon winding on GPU targets.
    #[must_use]
    pub fn mirrored_horizontal(&self) -> Self {
        Self {
            data: Arc::clone(&self.data),
            paint: self.paint,
            mirrored_x: !self.mirrored_x,
        }
    }

    /// Reports whether this icon is mirrored horizontally across its view box.
    pub fn is_mirrored_horizontal(&self) -> bool {
        self.mirrored_x
    }

    /// Uses the supplied SVG view box. Invalid rectangles leave the view box unchanged.
    #[must_use]
    pub fn with_view_box(mut self, view_box: Rect) -> Self {
        let _ = self.set_view_box(view_box);
        self
    }

    /// Changes the view box and invalidates the shared mask if the rectangle changed.
    #[must_use]
    pub fn set_view_box(&mut self, view_box: Rect) -> bool {
        if view_box == self.view_box() || !valid_view_box(view_box) {
            return false;
        }
        self.data = Self::mask_data(self.data.paths.clone(), view_box, None);
        true
    }

    /// Returns the source rectangle in SVG coordinate units.
    pub fn view_box(&self) -> Rect {
        self.data.view_box
    }

    /// Fits the view box in the available destination without stretching.
    #[must_use]
    pub fn fit_rect(&self, bounds: Rect) -> Rect {
        let view_box = self.view_box();
        TextureFit::Contain.fit_rect(bounds, [view_box.width, view_box.height])
    }

    /// Maximum stroke expansion across both view-box and logical-pixel stroked paths.
    ///
    /// Returns the larger of [`Self::view_box_stroke_outset`] and
    /// [`Self::logical_stroke_outset`]; this is always nonzero whenever any path
    /// has a positive stroke outset.
    pub fn stroke_outset(&self) -> f32 {
        self.data
            .view_box_stroke_outset
            .max(self.data.logical_stroke_outset)
    }

    /// Maximum stroke expansion for [`StrokeScaleMode::ViewBox`] paths, in view-box units.
    pub fn view_box_stroke_outset(&self) -> f32 {
        self.data.view_box_stroke_outset
    }

    /// Maximum stroke expansion for [`StrokeScaleMode::NonScaling`] paths, in logical pixels.
    pub fn logical_stroke_outset(&self) -> f32 {
        self.data.logical_stroke_outset
    }

    /// Bounds the fitted and optionally pixel-snapped geometry, including stroke overhang.
    #[must_use]
    pub fn paint_bounds(&self, bounds: Rect, snap: Option<PixelSnap>) -> Rect {
        let mut fitted = self.fit_rect(bounds);
        if let Some(snap) = snap {
            fitted = snap.rect(fitted);
        }
        let view_box = self.view_box();
        let vb_outset = f64::from(self.data.view_box_stroke_outset);
        let logical_outset = f64::from(self.data.logical_stroke_outset);
        let pad_x = (vb_outset * f64::from(fitted.width) / f64::from(view_box.width))
            .max(logical_outset) as f32;
        let pad_y = (vb_outset * f64::from(fitted.height) / f64::from(view_box.height))
            .max(logical_outset) as f32;
        Rect::new(
            fitted.x - pad_x,
            fitted.y - pad_y,
            fitted.width + 2.0 * pad_x,
            fitted.height + 2.0 * pad_y,
        )
    }

    /// Replaces the path data. All supplied paths share the icon-level paint properties.
    /// Returns whether the painted paths changed.
    #[must_use]
    pub fn set_path_data<'a>(&mut self, paths: impl Iterator<Item = &'a str> + Clone) -> bool {
        let paths = paths.filter(|path| !path.is_empty());
        let previous = self.paths();
        if previous
            .iter()
            .map(|path| path.data.as_ref())
            .eq(paths.clone())
            && previous.iter().all(|path| self.paint.matches(path))
        {
            return false;
        }
        self.paint.property_paths = true;
        let paths = paths
            .map(|data| {
                let mut path = IconPath::new(data.to_owned(), IconStyle::Fill);
                self.paint.apply(&mut path);
                path
            })
            .collect();
        self.data = Self::mask_data(paths, self.view_box(), None);
        true
    }

    /// Sets the stroke width in view-box units ([`StrokeScaleMode::ViewBox`]).
    /// Zero selects the fill rule. Rejects negative and nonfinite widths.
    #[must_use]
    pub fn set_stroke_width(&mut self, width: f32) -> bool {
        self.set_stroke_width_with_mode(width, StrokeScaleMode::ViewBox)
    }

    /// Sets the stroke width in logical pixels ([`StrokeScaleMode::NonScaling`]).
    /// Zero selects the fill rule. Rejects negative and nonfinite widths.
    #[must_use]
    pub fn set_logical_stroke_width(&mut self, logical_px: f32) -> bool {
        self.set_stroke_width_with_mode(logical_px, StrokeScaleMode::NonScaling)
    }

    fn set_stroke_width_with_mode(&mut self, width: f32, mode: StrokeScaleMode) -> bool {
        if !width.is_finite() || width < 0.0 {
            return false;
        }
        if self.paths().len() > 1 && !self.paint.property_paths {
            return self.edit_mixed_paths(|paths, paint| {
                paint.stroke_width = (width > 0.0).then_some(width);
                paint.stroke_scale_mode = if width > 0.0 {
                    mode
                } else {
                    StrokeScaleMode::ViewBox
                };
                let has_strokes = paths
                    .iter()
                    .any(|path| matches!(path.style, IconStyle::Stroke { .. }));
                let mut changed = false;
                for path in paths.iter_mut() {
                    let is_stroked = matches!(path.style, IconStyle::Stroke { .. });
                    if has_strokes && !is_stroked {
                        continue;
                    }
                    let (new_style, new_mode) = if width > 0.0 {
                        (IconStyle::Stroke { width }, mode)
                    } else if paint.even_odd_fill {
                        (IconStyle::EvenOddFill, StrokeScaleMode::ViewBox)
                    } else {
                        (IconStyle::Fill, StrokeScaleMode::ViewBox)
                    };
                    if path.style != new_style || path.stroke_scale_mode != new_mode {
                        path.style = new_style;
                        path.stroke_scale_mode = new_mode;
                        changed = true;
                    }
                }
                changed
            });
        }
        self.edit_paint(|paint| {
            paint.stroke_width = (width > 0.0).then_some(width);
            paint.stroke_scale_mode = if width > 0.0 {
                mode
            } else {
                StrokeScaleMode::ViewBox
            };
        })
    }

    /// Selects the icon-level fill rule and reports whether the painted paths changed.
    #[must_use]
    pub fn set_even_odd_fill(&mut self, even_odd: bool) -> bool {
        if self.paths().len() > 1 && !self.paint.property_paths {
            return self.edit_mixed_paths(|paths, paint| {
                paint.even_odd_fill = even_odd;
                let fill_style = if even_odd {
                    IconStyle::EvenOddFill
                } else {
                    IconStyle::Fill
                };
                let mut changed = false;
                for path in paths.iter_mut() {
                    if !matches!(path.style, IconStyle::Stroke { .. }) && path.style != fill_style {
                        path.style = fill_style;
                        changed = true;
                    }
                }
                changed
            });
        }
        self.edit_paint(|paint| paint.even_odd_fill = even_odd)
    }

    /// Selects the icon-level stroke cap and reports whether the painted paths changed.
    #[must_use]
    pub fn set_stroke_line_cap(&mut self, cap: StrokeLineCap) -> bool {
        if self.paths().len() > 1 && !self.paint.property_paths {
            return self.edit_mixed_paths(|paths, paint| {
                paint.line_cap = cap;
                let mut changed = false;
                for path in paths.iter_mut() {
                    if matches!(path.style, IconStyle::Stroke { .. }) && path.line_cap != cap {
                        path.line_cap = cap;
                        changed = true;
                    }
                }
                changed
            });
        }
        self.edit_paint(|paint| paint.line_cap = cap)
    }

    /// Selects the icon-level stroke join and reports whether the painted paths changed.
    #[must_use]
    pub fn set_stroke_line_join(&mut self, join: StrokeLineJoin) -> bool {
        if self.paths().len() > 1 && !self.paint.property_paths {
            return self.edit_mixed_paths(|paths, paint| {
                paint.line_join = join;
                let mut changed = false;
                for path in paths.iter_mut() {
                    if matches!(path.style, IconStyle::Stroke { .. }) && path.line_join != join {
                        path.line_join = join;
                        changed = true;
                    }
                }
                changed
            });
        }
        self.edit_paint(|paint| paint.line_join = join)
    }

    fn edit_mixed_paths(
        &mut self,
        edit: impl FnOnce(&mut [IconPath], &mut PathPaint) -> bool,
    ) -> bool {
        let mut paths = self.data.paths.clone();
        if !edit(&mut paths, &mut self.paint) {
            return false;
        }
        self.data = Self::mask_data(paths, self.view_box(), Some(self.mask_identity()));
        true
    }

    fn edit_paint(&mut self, edit: impl FnOnce(&mut PathPaint)) -> bool {
        let multi_path = self.paths().len() > 1;
        let previous = self.paint;
        edit(&mut self.paint);
        if self.paths().iter().all(|path| self.paint.matches(path)) {
            return multi_path && self.paint != previous;
        }
        let mut paths = self.data.paths.clone();
        for path in &mut paths {
            self.paint.apply(path);
        }
        self.data = Self::mask_data(paths, self.view_box(), Some(self.mask_identity()));
        true
    }

    /// Shares the existing mask identity when a rebuilt icon paints the same geometry.
    pub fn reuse_mask(&mut self, previous: &Self) {
        if self.data.id != previous.data.id
            && self.view_box() == previous.view_box()
            && self.paths() == previous.paths()
        {
            self.data.clone_from(&previous.data);
        }
    }

    /// Captures the current mask identity without retaining the SVG paths.
    pub fn mask_identity(&self) -> IconMaskIdentity {
        IconMaskIdentity {
            id: self.id(),
            fingerprint: self.fingerprint(),
        }
    }

    fn mask_data(
        paths: Box<[IconPath]>,
        view_box: Rect,
        previous: Option<IconMaskIdentity>,
    ) -> Arc<IconData> {
        let mut hash = DefaultHasher::new();
        hash.write(bytemuck::bytes_of(&view_box));
        paths.len().hash(&mut hash);
        let mut view_box_stroke_outset = 0.0_f32;
        let mut logical_stroke_outset = 0.0_f32;
        for path in &paths {
            path.data.hash(&mut hash);
            std::mem::discriminant(&path.style).hash(&mut hash);
            if let IconStyle::Stroke { width } = path.style {
                width.to_bits().hash(&mut hash);
                path.line_cap.hash(&mut hash);
                path.line_join.hash(&mut hash);
                path.stroke_scale_mode.hash(&mut hash);
                match path.stroke_scale_mode {
                    StrokeScaleMode::ViewBox => {
                        view_box_stroke_outset = view_box_stroke_outset.max(path.stroke_outset());
                    }
                    StrokeScaleMode::NonScaling => {
                        logical_stroke_outset = logical_stroke_outset.max(path.stroke_outset());
                    }
                }
            }
        }
        let fingerprint = hash.finish();
        let id = previous
            .filter(|identity| identity.fingerprint == fingerprint)
            .map_or_else(
                || IconId(next_id(&NEXT_ICON) & !MIRRORED_X_ID_BIT),
                |identity| IconId(identity.id.0 & !MIRRORED_X_ID_BIT),
            );
        Arc::new(IconData {
            id,
            view_box,
            paths,
            view_box_stroke_outset,
            logical_stroke_outset,
            fingerprint,
        })
    }

    /// Decodes a monochrome SVG icon document containing one or more `<path>` elements.
    ///
    /// Supports `viewBox`, `fill`, `fill-rule`, `stroke`, `stroke-width`, `stroke-linecap`,
    /// `stroke-linejoin`, and `vector-effect="non-scaling-stroke"` on `<svg>` and `<path>`,
    /// with per-path attributes overriding `<svg>` defaults. Returns `None` if the input is
    /// malformed, exceeds safety limits, or has no drawable `<path d="...">` geometry.
    #[must_use]
    pub fn from_svg_bytes(bytes: &[u8]) -> Option<Self> {
        const MAX_SVG_BYTES: usize = 256 * 1024;
        const MAX_PATHS: usize = 256;
        if bytes.is_empty() || bytes.len() > MAX_SVG_BYTES {
            return None;
        }
        let text = std::str::from_utf8(bytes).ok()?;
        let (svg_attrs, mut cursor) = find_svg_tag(text, "<svg")?;
        let view_box = svg_attr(svg_attrs, "viewBox")
            .and_then(parse_svg_view_box)
            .unwrap_or(Self::DEFAULT_VIEW_BOX);
        let root_style = SvgPaintAttrs::parse(svg_attrs, SvgPaintAttrs::default());

        let mut paths = Vec::new();
        while let Some((attrs, rest)) = find_svg_tag(cursor, "<path") {
            cursor = rest;
            let Some(data) = svg_attr(attrs, "d").filter(|d| !d.trim().is_empty()) else {
                continue;
            };
            if paths.len() >= MAX_PATHS {
                return None;
            }
            let paint = SvgPaintAttrs::parse(attrs, root_style);
            let Some(path) = paint.to_icon_path(data.trim()) else {
                continue;
            };
            paths.push(path);
        }
        if paths.is_empty() {
            return None;
        }
        let uniform_paint = paths.first().and_then(|first| {
            paths
                .iter()
                .all(|path| {
                    path.style == first.style
                        && path.line_cap == first.line_cap
                        && path.line_join == first.line_join
                        && path.stroke_scale_mode == first.stroke_scale_mode
                })
                .then(|| PathPaint {
                    stroke_width: match first.style {
                        IconStyle::Stroke { width } => {
                            Some(if width.is_finite() { width } else { 0.0 })
                        }
                        _ => None,
                    },
                    stroke_scale_mode: if matches!(first.style, IconStyle::Stroke { .. }) {
                        first.stroke_scale_mode
                    } else {
                        StrokeScaleMode::ViewBox
                    },
                    even_odd_fill: first.style == IconStyle::EvenOddFill,
                    line_cap: first.line_cap,
                    line_join: first.line_join,
                    property_paths: true,
                })
        });
        let mut icon = Self::new(paths).with_view_box(view_box);
        if let Some(paint) = uniform_paint {
            icon.paint = paint;
        }
        Some(icon)
    }

    /// Returns the cache identity of the current mask geometry.
    pub fn id(&self) -> IconId {
        if self.mirrored_x {
            IconId(self.data.id.0 ^ MIRRORED_X_ID_BIT)
        } else {
            self.data.id
        }
    }

    /// Borrows the paths in their authored order.
    pub fn paths(&self) -> &[IconPath] {
        &self.data.paths
    }

    /// Estimates bytes held by the shared icon geometry, including owned path strings.
    /// Clones share this storage.
    pub fn estimated_heap_bytes(&self) -> usize {
        let paths = self.paths();
        paths.iter().fold(
            size_of::<IconData>() + 2 * size_of::<usize>() + size_of_val(paths),
            |bytes, path| {
                bytes.saturating_add(match &path.data {
                    Cow::Owned(data) => data.capacity(),
                    Cow::Borrowed(_) => 0,
                })
            },
        )
    }

    pub(crate) fn fingerprint(&self) -> u64 {
        if self.mirrored_x {
            let mut hash = DefaultHasher::new();
            self.data.fingerprint.hash(&mut hash);
            true.hash(&mut hash);
            hash.finish()
        } else {
            self.data.fingerprint
        }
    }
}

fn valid_view_box(view_box: Rect) -> bool {
    view_box.width > 0.0
        && view_box.height > 0.0
        && [
            view_box.x,
            view_box.y,
            view_box.x + view_box.width,
            view_box.y + view_box.height,
        ]
        .into_iter()
        .all(f32::is_finite)
}

#[derive(Clone, Copy, Default)]
struct SvgPaintAttrs<'a> {
    fill: Option<&'a str>,
    fill_rule: Option<&'a str>,
    stroke: Option<&'a str>,
    stroke_width: Option<f32>,
    line_cap: Option<StrokeLineCap>,
    line_join: Option<StrokeLineJoin>,
    stroke_scale_mode: Option<StrokeScaleMode>,
}

impl<'a> SvgPaintAttrs<'a> {
    fn parse(attrs: &'a str, base: Self) -> Self {
        let fill = svg_attr(attrs, "fill").or(base.fill);
        let fill_rule = svg_attr(attrs, "fill-rule").or(base.fill_rule);
        let stroke = svg_attr(attrs, "stroke").or(base.stroke);
        let stroke_width = svg_attr(attrs, "stroke-width")
            .and_then(|value| {
                value
                    .trim()
                    .strip_suffix("px")
                    .unwrap_or(value.trim())
                    .parse::<f32>()
                    .ok()
            })
            .filter(|w| w.is_finite() && *w >= 0.0)
            .or(base.stroke_width);
        let line_cap = svg_attr(attrs, "stroke-linecap")
            .and_then(|value| match value.trim() {
                "butt" => Some(StrokeLineCap::Butt),
                "round" => Some(StrokeLineCap::Round),
                "square" => Some(StrokeLineCap::Square),
                _ => None,
            })
            .or(base.line_cap);
        let line_join = svg_attr(attrs, "stroke-linejoin")
            .and_then(|value| match value.trim() {
                "miter" => Some(StrokeLineJoin::Miter),
                "round" => Some(StrokeLineJoin::Round),
                "bevel" => Some(StrokeLineJoin::Bevel),
                _ => None,
            })
            .or(base.line_join);
        let stroke_scale_mode = svg_attr(attrs, "vector-effect")
            .and_then(|value| match value.trim() {
                "non-scaling-stroke" => Some(StrokeScaleMode::NonScaling),
                "none" => Some(StrokeScaleMode::ViewBox),
                _ => None,
            })
            .or(base.stroke_scale_mode);
        Self {
            fill,
            fill_rule,
            stroke,
            stroke_width,
            line_cap,
            line_join,
            stroke_scale_mode,
        }
    }

    fn to_icon_path(self, data: &str) -> Option<IconPath> {
        let has_stroke = self
            .stroke
            .is_some_and(|value| !value.trim().eq_ignore_ascii_case("none"));
        if has_stroke {
            let width = self.stroke_width.unwrap_or(1.0);
            if width > 0.0 {
                return Some(
                    IconPath::new(data.to_owned(), IconStyle::Stroke { width })
                        .with_stroke_style(
                            self.line_cap.unwrap_or_default(),
                            self.line_join.unwrap_or_default(),
                        )
                        .with_stroke_scale_mode(self.stroke_scale_mode.unwrap_or_default()),
                );
            }
        }
        if self
            .fill
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("none"))
        {
            return None;
        }
        let style = if self
            .fill_rule
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("evenodd"))
        {
            IconStyle::EvenOddFill
        } else {
            IconStyle::Fill
        };
        Some(IconPath::new(data.to_owned(), style))
    }
}

fn find_svg_tag<'a>(mut cursor: &'a str, tag: &str) -> Option<(&'a str, &'a str)> {
    let tag_bytes = tag.as_bytes();
    while !cursor.is_empty() {
        let lt = cursor.find('<')?;
        let rest = cursor.get(lt..)?;
        if let Some(after_comment) = rest.strip_prefix("<!--") {
            let end = after_comment.find("-->")?;
            cursor = after_comment.get(end + 3..)?;
            continue;
        }
        if rest.as_bytes().starts_with(tag_bytes) {
            let after_tag = rest.get(tag.len()..)?;
            let next = after_tag.as_bytes().first().copied()?;
            if next.is_ascii_whitespace() || next == b'>' || next == b'/' {
                let close = find_tag_close(after_tag)?;
                let attrs = after_tag.get(..close)?;
                let tail = after_tag.get(close + 1..)?;
                return Some((attrs, tail));
            }
        }
        cursor = rest.get(1..)?;
    }
    None
}

fn find_tag_close(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn svg_attr<'a>(attrs: &'a str, name: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let name_bytes = name.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let key = &bytes[start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            i = i.saturating_add(1);
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let quote = *bytes.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        i += 1;
        let val_start = i;
        while i < bytes.len() && bytes[i] != quote {
            i += 1;
        }
        if i >= bytes.len() {
            return None;
        }
        let val = attrs.get(val_start..i)?;
        i += 1;
        if key == name_bytes {
            return Some(val);
        }
    }
    None
}

fn parse_svg_view_box(value: &str) -> Option<Rect> {
    let mut nums = value
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|part| !part.is_empty())
        .map(|part| part.parse::<f32>().ok());
    let x = nums.next()??;
    let y = nums.next()??;
    let w = nums.next()??;
    let h = nums.next()??;
    if nums.next().is_some() || w <= 0.0 || h <= 0.0 || !(x + w).is_finite() || !(y + h).is_finite()
    {
        return None;
    }
    Some(Rect::new(x, y, w, h))
}

impl PartialEq for Icon {
    fn eq(&self, other: &Self) -> bool {
        self.id() == other.id() && self.paint == other.paint
    }
}

impl Eq for Icon {}

fn positive_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(0.0)
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_svg_bytes_decodes_view_box_stroke_fill_rule_and_overrides() {
        let svg = br#"<!-- <svg viewBox="0 0 1 1"><path d="M0 0"/></svg> -->
            <svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.5px" stroke-linecap="square" stroke-linejoin="bevel">
                <path d="M2 2 L18 18"/>
                <path d="M4 16 L16 4" stroke="none" fill="currentColor" fill-rule="evenodd"/>
            </svg>"#;
        let icon = Icon::from_svg_bytes(svg).expect("valid SVG icon");
        assert_eq!(icon.view_box(), Rect::new(0.0, 0.0, 20.0, 20.0));
        assert_eq!(icon.paths().len(), 2);
        assert_eq!(icon.paths()[0].data, "M2 2 L18 18");
        assert_eq!(icon.paths()[0].style, IconStyle::Stroke { width: 1.5 });
        assert_eq!(icon.paths()[0].line_cap, StrokeLineCap::Square);
        assert_eq!(icon.paths()[0].line_join, StrokeLineJoin::Bevel);
        assert_eq!(icon.paths()[1].data, "M4 16 L16 4");
        assert_eq!(icon.paths()[1].style, IconStyle::EvenOddFill);
    }

    #[test]
    fn from_svg_bytes_multi_path_uniform_supports_override_and_mixed_preserves_paths() {
        let uniform =
            br#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.5">
            <path d="M4 12 H20"/><path d="M12 4 V20"/>
        </svg>"#;
        let mut icon = Icon::from_svg_bytes(uniform).expect("uniform multi-path icon");
        assert!(icon.set_stroke_width(2.25));
        assert!(
            icon.paths()
                .iter()
                .all(|path| path.style == IconStyle::Stroke { width: 2.25 })
        );

        let mixed = br#"<svg viewBox="0 0 24 24" fill="currentColor">
            <path d="M4 4 H10 V10 H4 Z"/>
            <path d="M12 12 L20 20" fill="none" stroke="currentColor" stroke-width="2"/>
        </svg>"#;
        let mut mixed_icon = Icon::from_svg_bytes(mixed).expect("mixed multi-path icon");
        assert!(mixed_icon.set_stroke_width(3.0));
        assert_eq!(mixed_icon.paths()[0].style, IconStyle::Fill);
        assert_eq!(
            mixed_icon.paths()[1].style,
            IconStyle::Stroke { width: 3.0 }
        );
        assert_eq!(
            mixed_icon.paths()[1].stroke_scale_mode(),
            StrokeScaleMode::ViewBox
        );
        // Setting logical stroke width targets only the stroked path and sets NonScaling.
        assert!(mixed_icon.set_logical_stroke_width(1.5));
        assert_eq!(mixed_icon.paths()[0].style, IconStyle::Fill);
        assert_eq!(
            mixed_icon.paths()[1].style,
            IconStyle::Stroke { width: 1.5 }
        );
        assert_eq!(
            mixed_icon.paths()[1].stroke_scale_mode(),
            StrokeScaleMode::NonScaling
        );
        // Idempotent repeat does not churn mask identity.
        let id = mixed_icon.id();
        assert!(!mixed_icon.set_logical_stroke_width(1.5));
        assert_eq!(mixed_icon.id(), id);
    }

    #[test]
    fn from_svg_bytes_parses_non_scaling_stroke_and_paint_bounds() {
        let svg = br#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" vector-effect="non-scaling-stroke">
            <path d="M2 12 H22"/>
            <path d="M12 2 V22" vector-effect="none"/>
        </svg>"#;
        let icon = Icon::from_svg_bytes(svg).expect("valid SVG");
        assert_eq!(
            icon.paths()[0].stroke_scale_mode(),
            StrokeScaleMode::NonScaling
        );
        assert_eq!(
            icon.paths()[1].stroke_scale_mode(),
            StrokeScaleMode::ViewBox
        );
        assert_eq!(icon.logical_stroke_outset(), 1.0);
        assert_eq!(icon.view_box_stroke_outset(), 1.0);

        // Pure non-scaling icon expands paint_bounds by logical outset regardless of size.
        let mut ns = Icon::from_svg_bytes(
            br#"<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" vector-effect="non-scaling-stroke"><path d="M2 12 H22"/></svg>"#,
        )
        .unwrap();
        let small = ns.paint_bounds(Rect::new(10.0, 10.0, 12.0, 12.0), None);
        assert_eq!(small, Rect::new(9.0, 9.0, 14.0, 14.0));
        let large = ns.paint_bounds(Rect::new(10.0, 10.0, 48.0, 48.0), None);
        assert_eq!(large, Rect::new(9.0, 9.0, 50.0, 50.0));
        let ns_id = ns.id();
        assert!(ns.set_stroke_width(2.0));
        assert_ne!(ns.id(), ns_id);
        assert_eq!(ns.paths()[0].stroke_scale_mode(), StrokeScaleMode::ViewBox);
    }

    #[test]
    fn from_svg_bytes_rejects_malformed_empty_commented_and_oversized() {
        assert!(Icon::from_svg_bytes(b"").is_none());
        assert!(Icon::from_svg_bytes(b"\xff\xfe").is_none());
        assert!(Icon::from_svg_bytes(b"<svgx><path d='M0 0'/></svgx>").is_none());
        assert!(Icon::from_svg_bytes(b"<svg><!-- <path d='M0 0'/> --></svg>").is_none());
        assert!(
            Icon::from_svg_bytes(b"<svg><path fill='none' stroke='none' d='M0 0'/></svg>")
                .is_none()
        );
        let oversized = vec![b' '; 256 * 1024 + 1];
        assert!(Icon::from_svg_bytes(&oversized).is_none());
    }

    #[test]
    fn mirrored_horizontal_toggles_identity_and_fingerprint_deterministically() {
        let icon = Icon::new([IconPath::new("M2 2H10V22H2Z", IconStyle::Fill)]);
        assert!(!icon.is_mirrored_horizontal());
        let mirrored = icon.mirrored_horizontal();
        assert!(mirrored.is_mirrored_horizontal());
        assert_ne!(mirrored.id(), icon.id());
        assert_ne!(mirrored.fingerprint(), icon.fingerprint());
        assert_ne!(mirrored, icon);
        assert_eq!(mirrored, icon.mirrored_horizontal());
        assert_eq!(mirrored.id(), icon.mirrored_horizontal().id());

        let restored = mirrored.mirrored_horizontal();
        assert!(!restored.is_mirrored_horizontal());
        assert_eq!(restored, icon);
        assert_eq!(restored.id(), icon.id());
        assert_eq!(restored.fingerprint(), icon.fingerprint());

        let mut edited = mirrored.clone();
        assert!(edited.set_view_box(Rect::new(0.0, 0.0, 32.0, 32.0)));
        assert!(edited.is_mirrored_horizontal());
        assert_ne!(edited.id(), mirrored.id());
    }
}
