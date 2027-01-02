//! Backend-neutral rendering contracts for Fret.
//!
//! `fret-render` carries zero `wgpu`, `winit`, or OS dependencies.
//! All commands use surface-local logical coordinates (`+x` right, `+y` down).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod batching;
pub mod bitmap_font;
#[doc(hidden)]
pub mod capacity;
mod clip;
pub mod color;
mod color_matrix;
pub mod damage;
pub mod draw_list;
mod font;
pub mod glyph;
mod homography;
mod icon;
mod layer_effect;
pub mod liquid_glass;
mod oklab;
mod paint_payload;
pub mod profile;
mod quad_shader;
#[cfg(feature = "raster")]
pub mod raster;
mod sprite;
pub mod surface;
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support;
pub mod types;
mod visual;

pub use batching::{BatchBreakCounts, BatchBreakReason};
pub use bitmap_font::{
    BitmapAtlasPage, BitmapFontColorMode, BitmapFontError, BmFontDesc, GridBitmapFontDesc,
    compile_bmfont_sfnt, compile_grid_bitmap_font_sfnt,
};
pub use clip::{
    ClipBox, ClipContour, ClipPolygon, ClipShape, MAX_CLIP_POLYGON_VERTICES, PixelSnap,
    corner_exponent, corner_smoothing,
};
pub use color_matrix::ColorMatrix;
pub use damage::{DamageHistory, DamageRegion};
pub use draw_list::{
    BgImagePaint, ClipPolygonId, DrawCmd, DrawList, DrawListCacheKey, DrawListReplayError,
    FontScope, GlyphGradientId, GlyphModulation, GlyphRunSource, LayerEffectId, MaterialPayload,
    MaterialPayloadError, QuadDecorationId, QuadPaint, QuadPaintId, ResolvedDrawCmd, SnapMode,
    TexturePaint, TexturePaintId, TransformId, next_font_namespace,
};
pub use font::{
    FontInstanceKey, FontResolver, FontSource, TtcError, extract_ttc_face, font_resolver,
};
pub use glyph::{
    GammaParams, GlyphMaskMeta, GlyphPaintId, GlyphPaintRecord, GlyphRunFlags, TextRenderMode,
};
pub use homography::Homography2d;
pub use icon::{
    Icon, IconId, IconMaskIdentity, IconPath, IconStyle, StrokeLineCap, StrokeLineJoin,
    StrokeScaleMode,
};
pub use layer_effect::{DropShadow, LayerBlur, LayerEffect, layer_pixel_bounds};
pub use liquid_glass::{
    LIQUID_GLASS_FLAG_CAUSTIC_SHADOW, LIQUID_GLASS_MATERIAL, LIQUID_GLASS_MORPH_MATERIAL,
    LIQUID_GLASS_MORPH_MAX_SHAPES, LIQUID_GLASS_SHADOW_PADDING, LiquidGlassCapsule,
    LiquidGlassMorphGroup, LiquidGlassParams,
};
pub use oklab::{linear_srgb_to_oklab, oklab_to_linear_srgb, oklch_gradient_stop};
pub use paint_payload::{
    BgImagePayloadIndex, BgImageRomTemplate, GpuBgImagePayload, GpuGradientPayload,
    GradientPayloadIndex, GradientRomTemplate, IndexedGradientInterpolation, PaintInkRef,
    PaintPayloadBuffer, PaintPayloadCacheKey, PaintTemplateId, PaintThemeContextId,
    clamp_nine_slice_insets, premultiply_linear_rgba,
};
pub use profile::{
    NoopProfiler, ProfileEvent, ProfileGuard, ProfileSpan, ProfilerSink, RecordingProfiler,
};
pub use quad_shader::{
    FRAME_SHADER_PRELUDE, GLYPH_SHADER_PRELUDE, MaterialAdmissionError, MaterialAdmissionPolicy,
    MaterialAdmissionReceipt, MaterialBindingKind, MaterialBindingReflection,
    MaterialBindingSummary, MaterialPayloadFieldReflection, MaterialShaderDigest,
    MaterialShaderReflection, QUAD_BACKDROP_SHADER_PRELUDE, QUAD_SHADER_PRELUDE,
    ShaderComposeError, ShaderComposer, ShaderFeatureFlags, ShaderModuleSource,
    admit_backdrop_material_wesl, admit_backdrop_material_wgsl, admit_glyph_material_wesl,
    admit_glyph_material_wgsl, admit_material_wesl, admit_material_wgsl,
    custom_backdrop_material_wgsl_source, custom_glyph_material_wgsl_source,
    custom_material_wgsl_source,
};
pub use sprite::{
    AlphaHitMask, AxisStretchMode, NineSliceStyle, SpriteRadialFill, linear_region_uv,
    map_bg_image_local_to_uv, map_sprite_local_to_uv, nearest_region_uv,
};
pub use surface::{SurfaceMapping, UiSurface};
pub use types::{
    Affine2d, AlphaMode, BorderColors, BorderWidths, Color, ColorTransfer, Corners, GlyphKey,
    MaterialId, NineSliceInsets, PositionedGlyph, Rect, TextureFit, TextureId, TextureSampling,
    UvRect,
};

pub use visual::{
    BackgroundClip, BlendMode, BorderStyle, BoxShadow, Gradient, GradientColorSpace, GradientStop,
    GradientView, Isolation, MAX_BOX_SHADOWS, MAX_GRADIENT_STOPS, QuadDecoration,
    QuadDecorationView, QuadPattern, ResolvedShadow,
};
