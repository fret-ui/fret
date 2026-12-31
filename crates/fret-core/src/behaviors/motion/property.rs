//! Mapping between authored motion values, retained style channels and numeric samples.

use super::spring::Epsilon;
use super::state::Sample;
use super::{MaterialParam, finite};
use crate::tree::accessors;
use crate::tree::style::{
    ShadowField, ShadowProperty, ShadowValue, StyleColumns, edit_decoration, edit_shadow,
    primary_shadow,
};
use crate::value::update;
use crate::{NodeId, NodeStyle, Transform2d, UiValue};
use fret_render::{BoxShadow, Color, QuadDecoration};
use smallvec::SmallVec;

pub(super) enum Channel<'a> {
    Color(&'a mut Color),
    Number(&'a mut f32),
    Vector(&'a mut [f32; 2]),
    Shadow(ShadowStorage<'a>, ShadowProperty),
}

pub(super) enum ShadowStorage<'a> {
    Authored(&'a mut Option<QuadDecoration>),
    Retained(&'a mut StyleColumns, NodeId),
}

fn shadow_channel(shadow: &mut BoxShadow, field: ShadowField) -> Channel<'_> {
    match field {
        ShadowField::Offset => Channel::Vector(shadow.offset_mut()),
        ShadowField::OffsetX => Channel::Number(&mut shadow.offset_mut()[0]),
        ShadowField::OffsetY => Channel::Number(&mut shadow.offset_mut()[1]),
        ShadowField::Blur => Channel::Number(shadow.blur_mut()),
        ShadowField::Spread => Channel::Number(shadow.spread_mut()),
        ShadowField::Color => Channel::Color(shadow.color_mut()),
    }
}

impl Channel<'_> {
    pub(super) fn read(&self) -> Sample {
        match self {
            Self::Color(color) => premultiplied(**color),
            Self::Number(n) => scalar(**n),
            Self::Vector(offset) => [offset[0], offset[1], 0.0, 0.0],
            Self::Shadow(storage, property) => {
                let decoration = match storage {
                    ShadowStorage::Authored(slot) => slot.as_ref(),
                    ShadowStorage::Retained(styles, id) => styles.decorations.get(*id),
                };
                let mut shadow = primary_shadow(decoration, property.inset);
                shadow_channel(&mut shadow, property.field).read()
            }
        }
        .map(finite)
    }
    pub(super) fn write(self, [r, g, b, a]: Sample) -> bool {
        match self {
            Self::Color(slot) => update(
                slot,
                if a > 1e-6 {
                    Color::from_linear(
                        finite(r / a),
                        finite(g / a),
                        finite(b / a),
                        a.clamp(0.0, 1.0),
                    )
                } else {
                    Color::TRANSPARENT
                },
            ),
            Self::Number(slot) => update(slot, r),
            Self::Vector(slot) => update(slot, [r, g]),
            Self::Shadow(storage, property) => {
                let edit = |decoration: &mut QuadDecoration| {
                    edit_shadow(decoration, property.inset, |shadow| {
                        shadow_channel(shadow, property.field).write([r, g, b, a])
                    })
                };
                match storage {
                    ShadowStorage::Authored(slot) => edit_decoration(slot, edit),
                    ShadowStorage::Retained(styles, id) => styles.edit_decoration(id, edit),
                }
                .unwrap_or(false)
            }
        }
    }
}

pub(super) fn finite_color(color: Color) -> Color {
    let [r, g, b, a] = color.to_array().map(finite);
    Color::from_linear(r, g, b, a)
}

accessors! {
    pub(super) fn scalar(number: f32) -> Sample = [number, 0.0, 0.0, 0.0];
    fn premultiplied(color: Color) -> Sample = {
        let Color { r, g, b, a } = finite_color(color);
        let a = a.clamp(0.0, 1.0);
        [r * a, g * a, b * a, a]
    };
    pub(super) fn mix(from: Sample, to: Sample, t: f32) -> Sample = std::array::from_fn(|i| {
        let delta = to[i] - from[i];
        if delta.is_finite() {
            from[i] + delta * t
        } else {
            let from = f64::from(from[i]);
            (from + (f64::from(to[i]) - from) * f64::from(t)) as f32
        }
    });
    pub(super) fn valid_duration(duration: f32) -> bool = duration.is_finite() && duration > 0.0;
}

macro_rules! motion_properties {
    (colors { $($(#[$color_doc:meta])* $color:ident : $rgb:ident => $names:pat,)* }
     spatial { $($(#[$spatial_doc:meta])* $spatial:ident : $axis:ident $([$index:literal])? => $name:literal,)* }
     shadows { $($(#[$shadow_doc:meta])* $shadow:ident : $field:ident, $inset:literal => $shadow_name:literal,)* }) => {
        /// Paint or transform channel supported by transitions and keyframes.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
        pub enum MotionProperty {
            $($(#[$color_doc])* $color,)*
            /// Overall node opacity as a fraction.
            Opacity,
            $($(#[$spatial_doc])* $spatial,)*
            $($(#[$shadow_doc])* $shadow,)*
            /// Typed field of a custom material's parameter payload.
            MaterialParam(MaterialParam),
        }

        impl MotionProperty {
            /// Resolves an authored property name, including typed custom material parameters.
            pub fn from_name(name: &str) -> Option<Self> {
                Some(match name {
                    $($names => Self::$color,)*
                    "opacity" => Self::Opacity,
                    $($name => Self::$spatial,)*
                    $($shadow_name => Self::$shadow,)*
                    _ => Self::MaterialParam(MaterialParam::from_name(name)?),
                })
            }
            pub(crate) fn spatial(self) -> bool { matches!(self, $(Self::$spatial)|*) }
            pub(super) fn shadow(self) -> Option<ShadowProperty> {
                match self {
                    $(Self::$shadow => Some(ShadowProperty { inset: $inset, field: ShadowField::$field }),)*
                    _ => None,
                }
            }
            pub(super) fn style(self, s: &mut NodeStyle) -> Option<Channel<'_>> {
                match self {
                    $(Self::$color => Some(Channel::Color(&mut s.$rgb)),)*
                    Self::Opacity => Some(Channel::Number(&mut s.opacity)),
                    _ => Some(Channel::Shadow(ShadowStorage::Authored(&mut s.decoration), self.shadow()?)),
                }
            }
            pub(super) fn retained(self, styles: &mut StyleColumns, id: NodeId) -> Option<Channel<'_>> {
                match self {
                    $(Self::$color => {
                        styles.flags.get(id)?;
                        Some(Channel::Color(&mut styles.visual[id].$rgb))
                    },)*
                    Self::Opacity => Some(Channel::Number(&mut styles.flags.get_mut(id)?.opacity)),
                    _ => Some(Channel::Shadow(ShadowStorage::Retained(styles, id), self.shadow()?)),
                }
            }
            pub(super) fn transform(self, t: &mut Transform2d) -> Option<Channel<'_>> {
                match self {
                    $(Self::$spatial => Some(Channel::Number(&mut t.$axis $([$index])?)),)*
                    _ => None,
                }
            }
            pub(super) fn value(self, value: &UiValue) -> Option<Sample> {
                if let Some(property) = self.shadow() {
                    return Some(match property.parse(value)? {
                        ShadowValue::Offset([x, y]) => [x, y, 0.0, 0.0],
                        ShadowValue::Scalar(value) => scalar(value),
                        ShadowValue::Color(color) => premultiplied(color),
                    });
                }
                match (self, value) {
                    (Self::MaterialParam(param), _) => param.sample(value),
                    ($(Self::$color)|*, UiValue::Color(color)) => Some(premultiplied(*color)),
                    ($(Self::$color)|*, UiValue::Null) => Some(self.style(&mut NodeStyle::default())?.read()),
                    ($(Self::$color)|*, _) => None,
                    (Self::Opacity, UiValue::Null) => Some(scalar(1.0)),
                    (_, UiValue::Null) if self.spatial() => Some(self.transform(&mut Transform2d::default())?.read()),
                    (Self::Rotation | Self::SkewX | Self::SkewY | Self::RotateX | Self::RotateY, UiValue::Str(angle)) =>
                        angle_radians(angle).map(scalar),
                    _ => value.pixel_scalar().map(scalar),
                }
            }
        }
    };
}

motion_properties! {
    colors {
        /// Background fill color.
        Background: background => "background" | "bg",
        /// Border stroke color.
        BorderColor: border_color => "border-color",
        /// Default text foreground color.
        TextColor: text_color => "color" | "text-color",
        /// Tint color applied to content such as images.
        Tint: tint => "tint",
    }
    spatial {
        /// Horizontal paint translation in logical pixels.
        TranslateX: translate[0] => "translate-x",
        /// Vertical paint translation in logical pixels.
        TranslateY: translate[1] => "translate-y",
        /// Depth translation for projected transforms.
        TranslateZ: translate_z => "translate-z",
        /// Horizontal scale about the transform origin.
        ScaleX: scale[0] => "scale-x",
        /// Vertical scale about the transform origin.
        ScaleY: scale[1] => "scale-y",
        /// In-plane rotation in radians.
        Rotation: rotation => "rotation",
        /// Horizontal shear angle in radians.
        SkewX: skew[0] => "skew-x",
        /// Vertical shear angle in radians.
        SkewY: skew[1] => "skew-y",
        /// Projected rotation about the horizontal axis, in radians.
        RotateX: rotate_x => "rotate-x",
        /// Projected rotation about the vertical axis, in radians.
        RotateY: rotate_y => "rotate-y",
        /// Perspective distance in logical pixels.
        Perspective: perspective => "perspective",
        /// Horizontal fraction of the border box used as the transform origin.
        OriginX: origin[0] => "origin-x",
        /// Vertical fraction of the border box used as the transform origin.
        OriginY: origin[1] => "origin-y",
    }
    shadows {
        /// Both offset components of the primary outer shadow.
        ShadowOffset: Offset, false => "shadow-offset",
        /// Horizontal offset of the primary outer shadow.
        ShadowOffsetX: OffsetX, false => "shadow-offset-x",
        /// Vertical offset of the primary outer shadow.
        ShadowOffsetY: OffsetY, false => "shadow-offset-y",
        /// Blur radius of the primary outer shadow.
        ShadowBlur: Blur, false => "shadow-blur",
        /// Spread of the primary outer shadow.
        ShadowSpread: Spread, false => "shadow-spread",
        /// Color of the primary outer shadow.
        ShadowColor: Color, false => "shadow-color",
        /// Horizontal offset of the primary inset shadow.
        InsetShadowOffsetX: OffsetX, true => "inset-shadow-offset-x",
        /// Vertical offset of the primary inset shadow.
        InsetShadowOffsetY: OffsetY, true => "inset-shadow-offset-y",
        /// Blur radius of the primary inset shadow.
        InsetShadowBlur: Blur, true => "inset-shadow-blur",
        /// Spread of the primary inset shadow.
        InsetShadowSpread: Spread, true => "inset-shadow-spread",
        /// Color of the primary inset shadow.
        InsetShadowColor: Color, true => "inset-shadow-color",
    }
}

fn angle_radians(text: &str) -> Option<f32> {
    let radians = if let Some(degrees) = text.strip_suffix("deg") {
        degrees.parse::<f32>().ok()?.to_radians()
    } else {
        text.strip_suffix("rad")?.parse().ok()?
    };
    radians.is_finite().then_some(radians)
}

impl MotionProperty {
    /// Encodes an authored value in the same sample space as retained motion.
    pub fn encode_sample(self, value: &UiValue) -> Option<[f32; 4]> {
        self.value(value)
    }

    /// Returns the neutral retained sample for an unset channel.
    pub fn default_sample(self) -> [f32; 4] {
        self.transform(&mut Transform2d::default())
            .map(|channel| channel.read())
            .or_else(|| {
                self.style(&mut NodeStyle::default())
                    .map(|channel| channel.read())
            })
            .unwrap_or_default()
    }

    pub(super) fn clamp(self, mut value: Sample) -> Sample {
        if self == Self::Opacity {
            value[0] = finite(value[0]).clamp(0.0, 1.0);
        } else if matches!(self, Self::ShadowBlur | Self::InsetShadowBlur) {
            value[0] = finite(value[0]).max(0.0);
        }
        value
    }

    pub(super) fn channels(self, value: Sample, mut visit: impl FnMut(Self, Sample)) {
        match self {
            Self::ShadowOffset => {
                visit(Self::ShadowOffsetX, scalar(value[0]));
                visit(Self::ShadowOffsetY, scalar(value[1]));
            }
            Self::MaterialParam(param)
                if MaterialParam::vec4(param.byte_offset()) == Some(param) =>
            {
                for (index, value) in value.into_iter().enumerate() {
                    if let Some(lane) = MaterialParam::float(param.byte_offset() + index as u8 * 4)
                    {
                        visit(Self::MaterialParam(lane), scalar(value));
                    }
                }
            }
            _ => visit(self, value),
        }
    }

    /// Returns the independent writer channels covered by this property.
    pub fn writer_channels(self) -> SmallVec<[Self; 4]> {
        let mut channels = SmallVec::new();
        self.channels([0.0; 4], |channel, _| channels.push(channel));
        channels
    }

    /// Color, border, tint, and shadow channels driven by theme palettes and appearance modes.
    pub(crate) fn is_appearance_property(self) -> bool {
        matches!(
            self,
            Self::Background
                | Self::BorderColor
                | Self::TextColor
                | Self::Tint
                | Self::ShadowOffset
                | Self::ShadowOffsetX
                | Self::ShadowOffsetY
                | Self::ShadowBlur
                | Self::ShadowSpread
                | Self::ShadowColor
                | Self::InsetShadowOffsetX
                | Self::InsetShadowOffsetY
                | Self::InsetShadowBlur
                | Self::InsetShadowSpread
                | Self::InsetShadowColor
        )
    }

    pub(super) fn overlaps(self, other: Self) -> bool {
        self == other
            || match (self, other) {
                (Self::ShadowOffset, Self::ShadowOffsetX | Self::ShadowOffsetY)
                | (Self::ShadowOffsetX | Self::ShadowOffsetY, Self::ShadowOffset) => true,
                (Self::MaterialParam(left), Self::MaterialParam(right)) => {
                    left.channel_mask() & right.channel_mask() != 0
                }
                _ => false,
            }
    }
}

impl MotionProperty {
    pub(super) fn convergence(self) -> Epsilon {
        match self {
            Self::TranslateX
            | Self::TranslateY
            | Self::TranslateZ
            | Self::Perspective
            | Self::ShadowOffset
            | Self::ShadowOffsetX
            | Self::ShadowOffsetY
            | Self::ShadowBlur
            | Self::ShadowSpread
            | Self::InsetShadowOffsetX
            | Self::InsetShadowOffsetY
            | Self::InsetShadowBlur
            | Self::InsetShadowSpread => Epsilon::PIXELS,
            Self::ScaleX
            | Self::ScaleY
            | Self::RotateX
            | Self::RotateY
            | Self::Rotation
            | Self::SkewX
            | Self::SkewY
            | Self::OriginX
            | Self::OriginY => Epsilon::TRANSFORM,
            Self::Opacity
            | Self::Background
            | Self::BorderColor
            | Self::TextColor
            | Self::Tint
            | Self::ShadowColor
            | Self::InsetShadowColor => Epsilon::COLOR,
            Self::MaterialParam(_) => Epsilon::VALUE,
        }
    }
}
