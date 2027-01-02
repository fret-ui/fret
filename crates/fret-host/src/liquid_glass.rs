//! Declarative `.fret` binding helpers for Fret's built-in `@fret/liquid-glass` material.
//!
//! Pairs [`fret_data::DataStore::material_registry_mut`] and [`BundleMaterialBinding`] with
//! the three payload layouts understood by the GPU and software Liquid Glass shaders:
//!
//! - [`LiquidGlassBindingLayout::Parameterless`] (`0` bytes): `@material("@fret/liquid-glass")`,
//!   which shades with [`fret_render::liquid_glass::LiquidGlassParams::clear_apple`] defaults.
//! - [`LiquidGlassBindingLayout::Compact`] (`32` bytes):
//!   `@material("@fret/liquid-glass", params: { bezel_width, ior, dispersion, frost, tint })`,
//!   overriding those five physical parameters on top of `clear_apple()` defaults.
//! - [`LiquidGlassBindingLayout::Full`] (`64` bytes): full 13-field [`LiquidGlassParams`](fret_render::liquid_glass::LiquidGlassParams)
//!   record matching [`LiquidGlassParams::to_payload_bytes`](fret_render::liquid_glass::LiquidGlassParams::to_payload_bytes).

use fret_data::{
    DataStore,
    asset::material::MaterialRegistryError,
    runtime::BundleMaterialBinding,
    schema::{DescriptorError, UniformDescriptor, UniformSemantic, UniformType},
};
use fret_render::{
    MaterialId,
    liquid_glass::{LIQUID_GLASS_HOST_PATH, LIQUID_GLASS_MATERIAL},
};
use thiserror::Error;

/// Supported declarative parameter layouts for `@material("@fret/liquid-glass", ...)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LiquidGlassBindingLayout {
    /// Zero-byte parameterless `@material("@fret/liquid-glass")` using `clear_apple()` defaults.
    Parameterless,
    /// 32-byte compact record `{ bezel_width, ior, dispersion, frost, tint }`.
    Compact,
    /// 64-byte full `LiquidGlassParams` record (13 fields including `flags`).
    Full,
}

/// Failure while registering or publishing `@fret/liquid-glass` on a [`DataStore`].
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum LiquidGlassBindError {
    /// Reflected uniform schema failed validation.
    #[error(transparent)]
    Descriptor(#[from] DescriptorError),
    /// Material registry rejected the ID or host publication path.
    #[error(transparent)]
    Registry(#[from] MaterialRegistryError),
}

#[cfg(feature = "source")]
const COMPACT_FIELDS: [&str; 5] = ["bezel_width", "dispersion", "frost", "ior", "tint"];

#[cfg(feature = "source")]
const FULL_FIELDS: [&str; 13] = [
    "bezel_height",
    "bezel_width",
    "corner_exponent",
    "corner_radius",
    "dispersion",
    "flags",
    "frost",
    "ior",
    "light_angle_rad",
    "refract_strength",
    "specular",
    "tint",
    "vibrancy",
];

/// Returns the reflected [`UniformDescriptor`] table matching `layout`.
#[must_use]
pub fn liquid_glass_uniform_descriptors(
    layout: LiquidGlassBindingLayout,
) -> Vec<UniformDescriptor> {
    match layout {
        LiquidGlassBindingLayout::Parameterless => Vec::new(),
        LiquidGlassBindingLayout::Compact => vec![
            UniformDescriptor::new("bezel_width".into(), UniformType::Float, 0).with_required(true),
            UniformDescriptor::new("ior".into(), UniformType::Float, 4).with_required(true),
            UniformDescriptor::new("dispersion".into(), UniformType::Float, 8).with_required(true),
            UniformDescriptor::new("frost".into(), UniformType::Float, 12).with_required(true),
            UniformDescriptor::new("tint".into(), UniformType::Vec4, 16)
                .with_semantic(Some(UniformSemantic::LinearRgba))
                .with_required(true),
        ],
        LiquidGlassBindingLayout::Full => vec![
            UniformDescriptor::new("corner_radius".into(), UniformType::Float, 0)
                .with_required(true),
            UniformDescriptor::new("corner_exponent".into(), UniformType::Float, 4)
                .with_required(true),
            UniformDescriptor::new("bezel_width".into(), UniformType::Float, 8).with_required(true),
            UniformDescriptor::new("bezel_height".into(), UniformType::Float, 12)
                .with_required(true),
            UniformDescriptor::new("ior".into(), UniformType::Float, 16).with_required(true),
            UniformDescriptor::new("refract_strength".into(), UniformType::Float, 20)
                .with_required(true),
            UniformDescriptor::new("dispersion".into(), UniformType::Float, 24).with_required(true),
            UniformDescriptor::new("frost".into(), UniformType::Float, 28).with_required(true),
            UniformDescriptor::new("tint".into(), UniformType::Vec4, 32)
                .with_semantic(Some(UniformSemantic::LinearRgba))
                .with_required(true),
            UniformDescriptor::new("vibrancy".into(), UniformType::Float, 48).with_required(true),
            UniformDescriptor::new("specular".into(), UniformType::Float, 52).with_required(true),
            UniformDescriptor::new("light_angle_rad".into(), UniformType::Float, 56)
                .with_required(true),
            UniformDescriptor::new("flags".into(), UniformType::U32, 60).with_required(true),
        ],
    }
}

/// Inspects a compiled [`fret_data::UiBlueprint`]'s reflected material shaders and detects
/// the matching [`LiquidGlassBindingLayout`] if `@fret/liquid-glass` is referenced.
#[cfg(feature = "source")]
#[must_use]
pub fn detect_liquid_glass_layout(
    blueprint: &fret_data::UiBlueprint,
) -> Option<LiquidGlassBindingLayout> {
    let shader = blueprint
        .material_shaders()
        .iter()
        .find(|shader| shader.name() == LIQUID_GLASS_MATERIAL)?;
    let params = shader.params();
    if params.is_empty() {
        return Some(LiquidGlassBindingLayout::Parameterless);
    }
    if params.len() == COMPACT_FIELDS.len()
        && params
            .iter()
            .zip(COMPACT_FIELDS)
            .all(|(param, expected)| param.name == expected)
    {
        return Some(LiquidGlassBindingLayout::Compact);
    }
    if params.len() == FULL_FIELDS.len()
        && params
            .iter()
            .zip(FULL_FIELDS)
            .all(|(param, expected)| param.name == expected)
    {
        return Some(LiquidGlassBindingLayout::Full);
    }
    None
}

/// Registers `material_id` in `store`'s [`MaterialRegistry`](fret_data::asset::material::MaterialRegistry),
/// publishes it at [`LIQUID_GLASS_HOST_PATH`], and returns a [`BundleMaterialBinding`] ready to
/// pass to `MountOptions::with_materials` or `BundleMountOptions::with_materials`.
pub fn bind_liquid_glass_material(
    store: &mut DataStore,
    material_id: MaterialId,
    layout: LiquidGlassBindingLayout,
) -> Result<BundleMaterialBinding, LiquidGlassBindError> {
    let path = store.path(LIQUID_GLASS_HOST_PATH);
    let _ = store.set(path, 0.into());
    let uniforms = liquid_glass_uniform_descriptors(layout);
    let binding = BundleMaterialBinding::new(LIQUID_GLASS_MATERIAL, path, &uniforms)?;
    let generation = store
        .material_registry_mut()
        .register(material_id, binding.layout().clone())?;
    let _ = store.set_registered_material(path, material_id, generation)?;
    Ok(binding)
}
