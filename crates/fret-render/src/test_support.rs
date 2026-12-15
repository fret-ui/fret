//! Canonical DrawList scenes and pixel probes for CPU, WGPU, and FFI packet parity.

use crate::{DrawList, IndexedGradientInterpolation, TextureId};

mod scenes;

pub use scenes::hdr_reference_pixels;

/// Physical and logical extent of every scene at scale 1.
pub const SIZE: [u32; 2] = [48, 36];
/// External image slot used by the textured cases.
pub const TEXTURE_ID: TextureId = TextureId(1);

/// Each case describes a complete offscreen frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Case {
    /// Indexed paint, nested clipping, a ring, and the four fitted sprite modes.
    IndexedPaints,
    /// Indexed interpolation between two well-defined colors.
    Gradient(IndexedGradientInterpolation),
    /// The original near-white f32 cube-root regression.
    OklchNearWhite,
    /// The nearest red component below the powerless-hue chroma cutoff.
    OklchBelowCutoff,
    /// One f32 step across the cutoff, retaining the cyan hue.
    OklchAboveCutoff,
    /// Neutral gray borrows red hue.
    OklchGray,
    /// Two neutral stops have no hue.
    OklchNeutrals,
    /// Transparent blue to opaque red.
    OklchTransparent,
    /// The shorter arc crosses the signed atan2 discontinuity.
    OklchWrap,
    /// Out-of-gamut Oklab over a backdrop, with an equivalent decoration gradient.
    OklabOverColor,
    /// `bg_image` minified across poison mip levels and a repeat seam.
    MinifiedBackground,
    /// `bg_image` under a non-identity transform with tint and opacity.
    TransformedBackground,
    /// Nine-slice panels with different corner scales.
    NineSlice,
    /// Magnified sprite spanning UVs beyond both texture edges.
    SpriteClamp,
    /// Source-over of two translucent colors through a rounded clip.
    RoundedComposite,
    /// Opaque linear swatches below and above SDR white.
    HdrTones,
}

/// The set of scenes exercised by every backend.
pub const CASES: &[Case] = &[
    Case::IndexedPaints,
    Case::Gradient(IndexedGradientInterpolation::Linear),
    Case::Gradient(IndexedGradientInterpolation::Srgb),
    Case::Gradient(IndexedGradientInterpolation::Oklab),
    Case::Gradient(IndexedGradientInterpolation::Oklch),
    Case::OklchNearWhite,
    Case::OklchBelowCutoff,
    Case::OklchAboveCutoff,
    Case::OklchGray,
    Case::OklchNeutrals,
    Case::OklchTransparent,
    Case::OklchWrap,
    Case::OklabOverColor,
    Case::MinifiedBackground,
    Case::TransformedBackground,
    Case::NineSlice,
    Case::SpriteClamp,
    Case::RoundedComposite,
    Case::HdrTones,
];

impl Case {
    /// Stable name for assertion messages and visual artifacts.
    pub const fn name(self) -> &'static str {
        use IndexedGradientInterpolation::{Linear, Oklab, Oklch, Srgb};
        match self {
            Self::IndexedPaints => "indexed-paints",
            Self::Gradient(Linear) => "gradient-linear",
            Self::Gradient(Srgb) => "gradient-srgb",
            Self::Gradient(Oklab) => "gradient-oklab",
            Self::Gradient(Oklch) => "gradient-oklch",
            Self::OklchNearWhite => "oklch-near-white",
            Self::OklchBelowCutoff => "oklch-below-cutoff",
            Self::OklchAboveCutoff => "oklch-above-cutoff",
            Self::OklchGray => "oklch-gray",
            Self::OklchNeutrals => "oklch-neutrals",
            Self::OklchTransparent => "oklch-transparent",
            Self::OklchWrap => "oklch-wrap",
            Self::OklabOverColor => "oklab-over-color",
            Self::MinifiedBackground => "minified-bg-image",
            Self::TransformedBackground => "transformed-bg-image",
            Self::NineSlice => "nine-slice",
            Self::SpriteClamp => "sprite-clamp",
            Self::RoundedComposite => "rounded-composite",
            Self::HdrTones => "hdr-tones",
        }
    }

    /// Polar interpolation has a one-code-point parity budget on SDR attachments.
    pub const fn is_oklch(self) -> bool {
        matches!(
            self,
            Self::Gradient(IndexedGradientInterpolation::Oklch)
                | Self::OklchNearWhite
                | Self::OklchBelowCutoff
                | Self::OklchAboveCutoff
                | Self::OklchGray
                | Self::OklchNeutrals
                | Self::OklchTransparent
                | Self::OklchWrap
        )
    }

    /// Constructs the list and caller-owned resources for the case.
    pub fn build(self) -> Scene {
        scenes::build(self)
    }

    /// Certifies the software reference against independent pixel probes.
    #[track_caller]
    pub fn assert_cpu_pixels(self, pixels: &[[u8; 4]]) {
        use IndexedGradientInterpolation::{Linear, Oklab, Oklch, Srgb};

        assert_eq!(pixels.len(), (SIZE[0] * SIZE[1]) as usize);
        let pixel = |x: usize, y: usize| pixels[SIZE[0] as usize * y + x];
        let near = |x, y, expected: [u8; 4], tolerance| {
            let actual = pixel(x, y);
            assert!(
                actual
                    .into_iter()
                    .zip(expected)
                    .all(|(a, b)| a.abs_diff(b) <= tolerance),
                "{} at ({x}, {y}): {actual:?}, expected {expected:?}",
                self.name(),
            );
        };
        match self {
            Self::IndexedPaints => {
                assert!(pixel(4, 11)[1] > 245);
                assert!(pixel(8, 11)[0] > pixel(8, 11)[2]);
                assert!(pixel(30, 8)[3].abs_diff(64) <= 1);
                assert_eq!(pixel(1, 26), [255, 0, 0, 255]);
                assert_eq!(pixel(3, 26), [0, 255, 0, 255]);
                assert_eq!(pixel(36, 25)[3], 0);
                assert_eq!(pixel(41, 29)[3], 255);
            }
            Self::Gradient(space) => {
                let midpoint = match space {
                    Linear => [188, 0, 188, 255],
                    Srgb => [128, 0, 128, 255],
                    Oklab => [140, 83, 162, 255],
                    Oklch => [222, 95, 121, 255],
                };
                near(24, 12, midpoint, 1);
            }
            Self::OklchNearWhite => near(24, 12, [255, 161, 145, 255], 1),
            Self::OklchBelowCutoff => near(24, 12, [255, 161, 145, 255], 1),
            Self::OklchAboveCutoff => near(24, 12, [194, 203, 99, 255], 1),
            Self::OklchGray => near(24, 12, [181, 84, 71, 255], 1),
            Self::OklchNeutrals => near(24, 12, [174, 174, 174, 255], 1),
            Self::OklchTransparent => near(24, 12, [255, 0, 0, 128], 1),
            Self::OklchWrap => near(24, 12, [56, 163, 145, 255], 1),
            Self::OklabOverColor => {
                let indexed = pixel(24, 9);
                let decoration = pixel(24, 27);
                assert_eq!(indexed[3], 255);
                assert_eq!(decoration[3], 255);
                // Clamping out-of-gamut red before source-over preserves the backdrop contribution.
                near(24, 9, decoration, 1);
                assert!(
                    indexed[0] >= 84 && decoration[0] >= 84,
                    "{indexed:?} vs {decoration:?}"
                );
            }
            Self::MinifiedBackground | Self::SpriteClamp => {
                assert_eq!(pixel(8, 10), [255, 0, 0, 255]);
                assert_eq!(pixel(39, 10), [0, 255, 0, 255]);
            }
            Self::TransformedBackground => {
                near(14, 8, [137, 0, 0, 64], 1);
                near(29, 8, [137, 188, 255, 64], 1);
                assert_eq!(pixel(13, 8), [0; 4]);
            }
            Self::NineSlice => {
                assert_eq!(pixel(3, 5), [255, 0, 0, 255]);
                assert_eq!(pixel(4, 5), [0, 255, 255, 255]);
                assert_eq!(pixel(20, 6), [255, 0, 0, 255]);
                assert_eq!(pixel(21, 6), [0, 255, 255, 255]);
                assert_eq!(pixel(42, 5), [0, 255, 0, 255]);
                assert_eq!(pixel(19, 28), [0, 0, 255, 255]);
                assert_eq!(pixel(42, 28), [0, 0, 0, 255]);
                assert_eq!(pixel(30, 16), [255; 4]);
            }
            Self::RoundedComposite => {
                assert_eq!(pixel(0, 0), [0; 4]);
                assert_eq!(pixel(10, 6), [255, 0, 0, 128]);
                near(24, 18, [156, 0, 213, 191], 1);
                assert!((129..191).contains(&pixel(11, 8)[3]));
            }
            Self::HdrTones => {
                for (i, (actual, linear)) in pixels.iter().zip(hdr_reference_pixels()).enumerate() {
                    near(
                        i % SIZE[0] as usize,
                        i / SIZE[0] as usize,
                        linear_to_rgba8(linear),
                        1,
                    );
                    assert_eq!(actual[3], 255);
                }
            }
        }
    }
}

/// An owned DrawList with one optional external image.
#[derive(Debug)]
pub struct Scene {
    case: Case,
    draw_list: DrawList,
    texture: Option<Texture>,
    instance_count: u32,
}

impl Scene {
    /// Which case built this scene.
    pub fn case(&self) -> Case {
        self.case
    }

    /// The list consumed by each backend.
    pub fn draw_list(&self) -> &DrawList {
        &self.draw_list
    }

    /// Texture pixels and the sampler used to register them.
    pub fn texture(&self) -> Option<&Texture> {
        self.texture.as_ref()
    }

    /// Expected number of packed drawable instances.
    pub fn instance_count(&self) -> u32 {
        self.instance_count
    }
}

/// Straight sRGB texels plus optional solid colors for the higher mip levels.
#[derive(Debug)]
pub struct Texture {
    extent: [u32; 2],
    base: Vec<[u8; 4]>,
    higher_mips: &'static [[u8; 4]],
    repeats: bool,
}

impl Texture {
    /// Width and height of the base level.
    pub fn extent(&self) -> [u32; 2] {
        self.extent
    }

    /// Tightly packed straight RGBA8 pixels in row order.
    pub fn texels(&self) -> &[u8] {
        self.base.as_flattened()
    }

    /// Solid texels for each mip beyond level zero.
    pub fn higher_mips(&self) -> &[[u8; 4]] {
        self.higher_mips
    }

    /// Whether the registered sampler repeats at the edges.
    pub fn repeats(&self) -> bool {
        self.repeats
    }
}

/// Encodes linear RGB and linear alpha for an RGBA8 sRGB attachment.
pub fn linear_to_rgba8([r, g, b, a]: [f32; 4]) -> [u8; 4] {
    let encode = |value: f32| {
        let linear = value.clamp(0.0, 1.0);
        if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        }
    };
    [encode(r), encode(g), encode(b), a].map(|channel| (255.0 * channel).round() as u8)
}

/// Converts the CPU's straight sRGB output to the premultiplied GPU attachment encoding.
pub fn premultiplied_srgb([r, g, b, a]: [u8; 4]) -> [u8; 4] {
    linear_to_rgba8(crate::premultiply_linear_rgba(
        crate::Color::from_srgb8(r, g, b, a).to_array(),
    ))
}
