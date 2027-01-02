use std::time::Duration;

use fret_core::{
    NodeStyle, OccupantId, UiTree,
    layout::{DEFAULT_ROOT_FONT_SIZE, Length, ViewportMetrics},
    semantics::Orientation,
};
use fret_data::UiValue;
use fret_render::Color;
use smol_str::SmolStr;

pub(crate) const OPEN: crate::ControlPortSpec = crate::ControlPortSpec::new(
    fret_data::schema::PortPhase::Presence,
    "open",
    crate::PortKind::Bool,
)
.with_default_prop(Some("default-open"))
.with_request_action(Some("open_change"));

pub(crate) const fn value_props(port: crate::ControlPortSpec) -> [fret_data::schema::PropSpec; 2] {
    port.value_and_default_properties()
        .expect("port declares a default")
}

/// Publish Length in the catalog while accepting numeric pixels at the mount boundary.
pub(crate) const fn pixel_property(name: &'static str) -> fret_data::schema::PropertyCoercionSpec {
    fret_data::schema::PropertyCoercionSpec::new(
        name,
        name,
        fret_data::schema::PropertyCoercion::LengthPxToF64,
    )
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct AnchorProps {
    side: Option<fret_data::runtime::AnchorPlacementKeyword>,
    align: Option<fret_core::behaviors::PlacementAlign>,
    gap: Option<f32>,
    margin: Option<f32>,
}

impl AnchorProps {
    pub(crate) fn read(prop: &TypedProps<'_>) -> Self {
        use fret_core::behaviors::PlacementAlign::*;
        use fret_data::runtime::AnchorPlacementKeyword as K;
        let placement = prop.str("placement", K::from_name).flatten();
        let side = prop.str("side", K::from_name).flatten().or(placement);
        let align = prop
            .str("align", |name| match name {
                "start" => Some(Start),
                "center" => Some(Center),
                "end" => Some(End),
                _ => None,
            })
            .flatten()
            .or_else(|| {
                placement.map(|p| match p {
                    K::TopStart
                    | K::BottomStart
                    | K::LeftStart
                    | K::RightStart
                    | K::StartTop
                    | K::EndTop => Start,
                    K::TopEnd
                    | K::BottomEnd
                    | K::LeftEnd
                    | K::RightEnd
                    | K::StartBottom
                    | K::EndBottom => End,
                    _ => Center,
                })
            });
        Self {
            side,
            align,
            gap: prop.pixels("placement-gap").filter(|v| *v >= 0.0),
            margin: prop.pixels("placement-margin").filter(|v| *v >= 0.0),
        }
    }

    pub(crate) fn gap(&self) -> Option<f32> {
        self.gap
    }

    pub(crate) fn resolve(
        self,
        mut placement: fret_core::behaviors::Placement,
        rtl: bool,
    ) -> fret_core::behaviors::Placement {
        use fret_core::behaviors::PlacementSide::*;
        use fret_data::runtime::AnchorPlacementKeyword as K;
        placement.side = match self.side {
            Some(K::Top | K::TopStart | K::TopEnd) => Above,
            Some(K::Bottom | K::BottomStart | K::BottomEnd) => Below,
            Some(K::Left | K::LeftStart | K::LeftEnd) => Left,
            Some(K::Right | K::RightStart | K::RightEnd) => Right,
            Some(K::Start | K::StartTop | K::StartBottom) => {
                if rtl {
                    Right
                } else {
                    Left
                }
            }
            Some(K::End | K::EndTop | K::EndBottom) => {
                if rtl {
                    Left
                } else {
                    Right
                }
            }
            Some(K::Center) | None => placement.side,
        };
        placement.align = self.align.unwrap_or(placement.align);
        placement.gap = self.gap.unwrap_or(placement.gap);
        placement.margin = self.margin.unwrap_or(placement.margin);
        placement
    }
}

/// Reads evaluated controller props using the same conversions across control families.
#[derive(Clone, Copy)]
pub(crate) struct TypedProps<'a> {
    read: &'a dyn Fn(&str) -> UiValue,
    view: Option<ViewportMetrics>,
}

impl<'a> TypedProps<'a> {
    pub(crate) fn new(read: &'a dyn Fn(&str) -> UiValue) -> Self {
        Self { read, view: None }
    }

    pub(crate) fn with_view(mut self, view: Option<ViewportMetrics>) -> Self {
        self.view = view;
        self
    }

    pub(crate) fn raw(&self, name: &str) -> UiValue {
        (self.read)(name)
    }

    pub(crate) fn bool(&self, name: &str, default: bool) -> bool {
        self.opt_bool(name).unwrap_or(default)
    }

    pub(crate) fn opt_bool(&self, name: &str) -> Option<bool> {
        self.raw(name).as_bool()
    }

    pub(crate) fn i64(&self, name: &str) -> Option<i64> {
        self.raw(name).as_i64()
    }

    pub(crate) fn u64(&self, name: &str) -> Option<u64> {
        match self.raw(name) {
            UiValue::U64(value) => Some(value),
            UiValue::I64(value) => value.try_into().ok(),
            _ => None,
        }
    }

    pub(crate) fn positive(&self, name: &str) -> Option<f64> {
        self.finite_f64(name).filter(|value| *value > 0.0)
    }

    pub(crate) fn finite_f64(&self, name: &str) -> Option<f64> {
        scalar(&self.raw(name))
    }

    pub(crate) fn f64(&self, name: &str, default: f64) -> f64 {
        self.finite_f64(name).unwrap_or(default)
    }

    pub(crate) fn f32(&self, name: &str) -> Option<f32> {
        self.finite_f64(name).and_then(narrow_f32)
    }

    pub(crate) fn duration_ms(&self, name: &str) -> Option<Duration> {
        let millis = self
            .finite_f64(name)
            .filter(|value| !value.is_sign_negative())?;
        Duration::try_from_secs_f64(millis / 1000.0).ok()
    }

    /// Bounds the duration to the supplied maximum and uses the default for invalid input.
    pub(crate) fn clamped_duration_ms(
        &self,
        name: &str,
        default_ms: u64,
        max: Duration,
    ) -> Duration {
        self.duration_ms(name)
            .unwrap_or(Duration::from_millis(default_ms))
            .min(max)
    }

    pub(crate) fn length_px_or_scalar(&self, name: &str) -> Option<f64> {
        let mut read = |key: &str| (self.read)(key);
        length_px_or_scalar_dyn(name, self.view, &mut read)
    }

    pub(crate) fn pixels(&self, name: &str) -> Option<f32> {
        self.length_px_or_scalar(name).and_then(narrow_f32)
    }

    pub(crate) fn clamped_pixels(&self, name: &str, default: f64, min: f32) -> f32 {
        self.length_px_or_scalar(name)
            .unwrap_or(default)
            .clamp(f64::from(min), f64::from(f32::MAX)) as f32
    }

    pub(crate) fn nonnegative_pixels(&self, name: &str, default: f32) -> f32 {
        self.length_px_or_scalar(name)
            .filter(|value| !value.is_sign_negative())
            .and_then(narrow_f32)
            .unwrap_or(default)
    }

    pub(crate) fn str<R>(&self, name: &str, parse: impl FnOnce(&str) -> R) -> Option<R> {
        self.raw(name).as_str().map(parse)
    }

    pub(crate) fn smol_str(&self, name: &str) -> Option<SmolStr> {
        self.raw(name).as_str().map(SmolStr::new)
    }

    pub(crate) fn nonempty(&self, name: &str) -> Option<SmolStr> {
        self.smol_str(name).filter(|text| !text.is_empty())
    }

    pub(crate) fn angle(&self, name: &str) -> f32 {
        // Typed angles are radians. Integer literals represent degrees.
        let radians = match self.raw(name) {
            UiValue::I64(degrees) => (degrees.rem_euclid(360) as f64).to_radians(),
            UiValue::U64(degrees) => ((degrees % 360) as f64).to_radians(),
            UiValue::F64(radians) if radians.is_finite() => radians,
            _ => 0.0,
        };
        radians.rem_euclid(std::f64::consts::TAU) as f32
    }

    pub(crate) fn vec2(&self, name: &str) -> Option<[f32; 2]> {
        self.raw(name)
            .as_vec2()
            .filter(|point| point.iter().all(|v| v.is_finite()))
    }

    pub(crate) fn color(&self, name: &str) -> Option<Color> {
        self.raw(name).as_color().filter(|color| {
            [color.r, color.g, color.b, color.a]
                .into_iter()
                .all(f32::is_finite)
        })
    }

    pub(crate) fn orientation(&self, name: &str, default: Orientation) -> Orientation {
        self.str(name, |axis| match axis {
            "vertical" => Orientation::Vertical,
            "horizontal" => Orientation::Horizontal,
            _ => default,
        })
        .unwrap_or(default)
    }

    // The v1 compiler can publish min and max as lengths.
    pub(crate) fn numeric_bounds(&self, lower: f64, upper: f64) -> [f64; 2] {
        let [min, max] = [("minimum", "min"), ("maximum", "max")].map(|(name, fallback)| {
            self.length_px_or_scalar(name)
                .or_else(|| self.length_px_or_scalar(fallback))
        });
        let min = min.unwrap_or(lower);
        [min, max.unwrap_or(upper).max(min)]
    }
}

pub(crate) fn list_or_single(value: &UiValue) -> &[UiValue] {
    value
        .as_list()
        .unwrap_or_else(|| std::slice::from_ref(value))
}

pub(crate) fn scalar(value: &UiValue) -> Option<f64> {
    match *value {
        UiValue::F64(number) => number.is_finite().then_some(number),
        UiValue::U64(_) => value.as_f64(),
        UiValue::I64(integer) => {
            let number = integer as f64;
            // Widen before comparing so a rounded i64::MAX cannot saturate back.
            (number as i128 == i128::from(integer)).then_some(number)
        }
        _ => None,
    }
}

pub(crate) fn length_px_or_scalar(
    name: &str,
    view: Option<ViewportMetrics>,
    mut read: impl FnMut(&str) -> UiValue,
) -> Option<f64> {
    length_px_or_scalar_dyn(name, view, &mut read)
}

fn length_px_or_scalar_dyn(
    name: &str,
    view: Option<ViewportMetrics>,
    read: &mut dyn FnMut(&str) -> UiValue,
) -> Option<f64> {
    let value = read(name);
    let UiValue::Length(length) = value else {
        return scalar(&value);
    };
    let mut dimension = |axis: usize, key| {
        view.map(|view| f64::from(view.size()[axis]))
            .or_else(|| match read(key) {
                UiValue::Length(Length::Px(px)) => Some(f64::from(px)),
                _ => None,
            })
            .filter(|px| px.is_finite() && *px >= 0.0)
    };
    let pixels = match length {
        Length::Px(px) => f64::from(px),
        Length::Rem(rem) => {
            // A published root size already incorporates the accessibility scale.
            let root = view
                .map(|view| f64::from(view.root_font_size()))
                .filter(|size| size.is_finite() && *size > 0.0)
                .unwrap_or_else(|| {
                    f64::from(DEFAULT_ROOT_FONT_SIZE)
                        * scalar(&read("__controller_font_scale"))
                            .filter(|scale| *scale > 0.0)
                            .unwrap_or(1.0)
                });
            f64::from(rem) * root
        }
        Length::Vw(n) => f64::from(n) * dimension(0, "__controller_width")? / 100.0,
        Length::Vh(n) => f64::from(n) * dimension(1, "__controller_height")? / 100.0,
        Length::Vmin(n) => {
            f64::from(n)
                * dimension(0, "__controller_width")?.min(dimension(1, "__controller_height")?)
                / 100.0
        }
        Length::Vmax(n) => {
            f64::from(n)
                * dimension(0, "__controller_width")?.max(dimension(1, "__controller_height")?)
                / 100.0
        }
        _ => return None,
    };
    pixels.is_finite().then_some(pixels)
}

fn narrow_f32(value: f64) -> Option<f32> {
    let narrowed = value as f32;
    narrowed.is_finite().then_some(narrowed)
}

/// Scales a nonnegative pixel step while keeping its layout representation finite.
pub(crate) fn scaled_pixels(step: f32, count: usize) -> f32 {
    (f64::from(step) * count as f64).min(f64::from(f32::MAX)) as f32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OverrideStatus {
    /// Live node still holds the controller's applied override value.
    Applied,
    /// Live node was reset to the exact unchanged authored value (e.g. by a style
    /// re-projection on an unrelated pseudo-state change) and can be re-applied in place.
    AuthoredUnchanged,
    /// Occupant was retired or the authored value itself genuinely changed.
    Invalidated,
}

#[derive(Debug)]
pub(crate) struct LayoutOverride<T> {
    occupant: OccupantId,
    authored: T,
    applied: T,
}

impl<T: Copy + PartialEq> LayoutOverride<T> {
    pub(crate) fn apply(
        active: &mut Option<Self>,
        tree: &mut UiTree,
        target: Option<OccupantId>,
        field: impl Fn(&mut NodeStyle) -> &mut T,
        next: T,
    ) {
        if active
            .as_ref()
            .is_some_and(|old| Some(old.occupant) != target)
        {
            Self::clear(active, tree, &field);
        }
        let Some(occupant) = target.filter(|occupant| occupant.is_live_in(tree)) else {
            return;
        };
        let Some(mut style) = tree.style(occupant.node()) else {
            return;
        };
        let current = *field(&mut style);
        let authored = active
            .as_ref()
            .filter(|old| old.applied == current)
            .map_or(current, |old| old.authored);
        if current != next {
            let _ = tree
                .node_mut(occupant.node())
                .and_then(|mut node| node.edit_style(|style| *field(style) = next));
        }
        *active = Some(Self {
            occupant,
            authored,
            applied: next,
        });
    }

    pub(crate) fn status(
        &self,
        tree: &UiTree,
        field: impl Fn(&mut NodeStyle) -> &mut T,
    ) -> OverrideStatus {
        if !self.occupant.is_live_in(tree) {
            return OverrideStatus::Invalidated;
        }
        let Some(mut style) = tree.style(self.occupant.node()) else {
            return OverrideStatus::Invalidated;
        };
        let current = *field(&mut style);
        if current == self.applied {
            OverrideStatus::Applied
        } else if current == self.authored {
            OverrideStatus::AuthoredUnchanged
        } else {
            OverrideStatus::Invalidated
        }
    }

    pub(crate) fn is_current(
        &self,
        tree: &UiTree,
        field: impl Fn(&mut NodeStyle) -> &mut T,
    ) -> bool {
        self.status(tree, field) == OverrideStatus::Applied
    }

    pub(crate) fn reapply(&self, tree: &mut UiTree, field: impl Fn(&mut NodeStyle) -> &mut T) {
        if self.occupant.is_live_in(tree) {
            let _ = tree
                .node_mut(self.occupant.node())
                .and_then(|mut node| node.edit_style(|style| *field(style) = self.applied));
        }
    }

    pub(crate) fn clear(
        active: &mut Option<Self>,
        tree: &mut UiTree,
        field: impl Fn(&mut NodeStyle) -> &mut T,
    ) {
        if let Some(old) = active.take()
            && old.is_current(tree, &field)
        {
            let _ = tree
                .node_mut(old.occupant.node())
                .and_then(|mut node| node.edit_style(|style| *field(style) = old.authored));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_override_distinguishes_unchanged_authored_flush_from_invalidation() {
        use fret_core::{
            NodeKind,
            layout::{AxisSizing, Length},
        };

        let mut tree = UiTree::new();
        let node = tree.spawn(NodeKind::Box, Default::default());
        let occ = tree.occupant_id(node).unwrap();
        let authored = Some(AxisSizing::Fit);
        let applied = Some(AxisSizing::Length(Length::Px(139.0)));
        tree.node_mut(node)
            .unwrap()
            .edit_style(|style| style.h = authored)
            .unwrap();

        let mut slot = None;
        LayoutOverride::apply(
            &mut slot,
            &mut tree,
            Some(occ),
            |style| &mut style.h,
            applied,
        );
        let guard = slot.as_ref().unwrap();
        assert_eq!(
            guard.status(&tree, |style| &mut style.h),
            OverrideStatus::Applied
        );

        // Simulate fret-data re-flushing the exact unchanged authored value.
        tree.node_mut(node)
            .unwrap()
            .edit_style(|style| style.h = authored)
            .unwrap();
        assert_eq!(
            guard.status(&tree, |style| &mut style.h),
            OverrideStatus::AuthoredUnchanged
        );
        guard.reapply(&mut tree, |style| &mut style.h);
        assert_eq!(
            guard.status(&tree, |style| &mut style.h),
            OverrideStatus::Applied
        );
        assert_eq!(tree.style(node).unwrap().h, applied);

        // Simulate a genuine authored height change.
        let changed = Some(AxisSizing::Length(Length::Px(240.0)));
        tree.node_mut(node)
            .unwrap()
            .edit_style(|style| style.h = changed)
            .unwrap();
        assert_eq!(
            guard.status(&tree, |style| &mut style.h),
            OverrideStatus::Invalidated
        );
    }

    #[test]
    fn anchor_properties_resolve_inline_sides_and_preserve_host_defaults() {
        use fret_core::behaviors::{Placement, PlacementAlign, PlacementSide};
        let args = AnchorProps::read(&TypedProps::new(&|key: &str| match key {
            "placement" => "end_bottom".into(),
            "placement-gap" => UiValue::Length(Length::Px(8.0)),
            _ => UiValue::Null,
        }));
        for (rtl, side) in [(true, PlacementSide::Left), (false, PlacementSide::Right)] {
            let placed = args.resolve(
                Placement::default().with(|placement| placement.margin = 12.0),
                rtl,
            );
            assert_eq!((placed.side, placed.align), (side, PlacementAlign::End));
            assert_eq!((placed.gap, placed.margin), (8.0, 12.0));
        }
    }

    #[test]
    fn relative_lengths_use_the_presenting_surface_once() {
        let view = ViewportMetrics::new([800.0, 600.0]).with_root_font_size(20.0);
        for (length, expected) in [
            (Length::Rem(1.0), 20.0),
            (Length::Vw(10.0), 80.0),
            (Length::Vh(10.0), 60.0),
            (Length::Vmin(10.0), 60.0),
            (Length::Vmax(10.0), 80.0),
        ] {
            let read = |key: &str| match key {
                "__controller_font_scale" => UiValue::F64(1.25),
                _ => UiValue::Length(length),
            };
            let props = TypedProps::new(&read).with_view(Some(view));
            assert_eq!(props.pixels("size"), Some(expected));
        }
    }

    #[test]
    fn integer_scalars_require_an_exact_float_round_trip() {
        let boundary = 1_i64 << 53;
        for n in [boundary - 1, boundary, boundary + 2] {
            assert_eq!(scalar(&UiValue::U64(n as u64)), Some(n as f64));
            assert_eq!(scalar(&UiValue::I64(n)), Some(n as f64));
            assert_eq!(scalar(&UiValue::I64(-n)), Some(-n as f64));
        }
        assert_eq!(scalar(&UiValue::I64(i64::MIN)), Some(i64::MIN as f64));
        for value in [
            UiValue::U64((boundary + 1) as u64),
            UiValue::I64(boundary + 1),
            UiValue::I64(-boundary - 1),
            UiValue::I64(i64::MAX),
            UiValue::U64(u64::MAX),
        ] {
            assert_eq!(scalar(&value), None, "{value:?}");
        }
    }

    #[test]
    fn numeric_props_reject_nonfinite_values_and_narrowing_overflow() {
        let props = TypedProps::new(&|name: &str| match name {
            "nan" => UiValue::F64(f64::NAN),
            "overflow" => UiValue::F64(f64::MAX),
            "pixel" => UiValue::Length(Length::Px(12.0)),
            "infinite-pixel" => UiValue::Length(Length::Px(f32::INFINITY)),
            "infinite-color" => {
                UiValue::Color(Color::from_linear(0.0, 0.0, f32::NEG_INFINITY, 1.0))
            }
            "integer" => UiValue::I64(20),
            _ => UiValue::Null,
        });
        assert_eq!(props.f64("nan", 1.0), 1.0);
        assert_eq!(props.f32("overflow"), None);
        assert_eq!(props.finite_f64("pixel"), None);
        assert_eq!(props.pixels("pixel"), Some(12.0));
        assert_eq!(props.pixels("infinite-pixel"), None);
        assert_eq!(props.color("infinite-color"), None);
        assert_eq!(
            props.clamped_duration_ms("integer", 40, Duration::from_millis(5)),
            Duration::from_millis(5)
        );
    }

    #[test]
    fn nonnegative_props_check_the_sign_before_conversion() {
        for value in [-f64::from_bits(1), -1e-50, -0.0] {
            let read = |_: &str| UiValue::F64(value);
            let props = TypedProps::new(&read);
            assert_eq!(props.duration_ms("value"), None, "{value:?}");
            assert_eq!(props.nonnegative_pixels("value", 12.0), 12.0, "{value:?}");
        }
        let read_zero = |_: &str| UiValue::F64(0.0);
        let props = TypedProps::new(&read_zero);
        assert_eq!(props.duration_ms("value"), Some(Duration::ZERO));
        assert_eq!(props.nonnegative_pixels("value", 12.0).to_bits(), 0);
    }
}
