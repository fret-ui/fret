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

/// Default backdrop blur radius (logical pixels) for built-in `@fret/liquid-glass` registration.
pub const DEFAULT_LIQUID_GLASS_BLUR_RADIUS: f32 = 6.0;

/// Default backdrop saturation multiplier for built-in `@fret/liquid-glass` registration.
pub const DEFAULT_LIQUID_GLASS_SATURATION: f32 = 1.0;

/// Default backdrop capture padding (logical pixels) for built-in `@fret/liquid-glass` registration.
pub const DEFAULT_LIQUID_GLASS_BACKDROP_PADDING: f32 = 64.0;

/// Backdrop capture parameters used when registering the built-in `@fret/liquid-glass` GPU
/// material pipeline.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiquidGlassBackdropConfig {
    blur_radius: f32,
    saturation: f32,
    padding: f32,
}

impl Default for LiquidGlassBackdropConfig {
    fn default() -> Self {
        Self {
            blur_radius: DEFAULT_LIQUID_GLASS_BLUR_RADIUS,
            saturation: DEFAULT_LIQUID_GLASS_SATURATION,
            padding: DEFAULT_LIQUID_GLASS_BACKDROP_PADDING,
        }
    }
}

impl LiquidGlassBackdropConfig {
    /// Creates a backdrop configuration with Fret's Apple HIG Liquid Glass defaults.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            blur_radius: DEFAULT_LIQUID_GLASS_BLUR_RADIUS,
            saturation: DEFAULT_LIQUID_GLASS_SATURATION,
            padding: DEFAULT_LIQUID_GLASS_BACKDROP_PADDING,
        }
    }

    /// Sets the backdrop blur radius in logical pixels.
    #[must_use]
    pub const fn with_blur_radius(mut self, blur_radius: f32) -> Self {
        self.blur_radius = blur_radius;
        self
    }

    /// Sets the backdrop saturation multiplier.
    #[must_use]
    pub const fn with_saturation(mut self, saturation: f32) -> Self {
        self.saturation = saturation;
        self
    }

    /// Sets the backdrop capture padding in logical pixels.
    #[must_use]
    pub const fn with_padding(mut self, padding: f32) -> Self {
        self.padding = padding;
        self
    }

    /// Configured backdrop blur radius in logical pixels.
    #[must_use]
    pub const fn blur_radius(self) -> f32 {
        self.blur_radius
    }

    /// Configured backdrop saturation multiplier.
    #[must_use]
    pub const fn saturation(self) -> f32 {
        self.saturation
    }

    /// Configured backdrop capture padding in logical pixels.
    #[must_use]
    pub const fn padding(self) -> f32 {
        self.padding
    }
}

/// Resolves the actual composition [`fret_wgpu::PassTargetKey`] for `pass`, preferring its
/// linear SDR composition attachment format over the presentation swapchain `target`.
#[cfg(feature = "backend-wgpu")]
#[must_use]
pub fn composition_pass_target(
    pass: &fret_wgpu::UiPassState,
    target: fret_wgpu::PassTargetKey,
) -> fret_wgpu::PassTargetKey {
    pass.sdr_surface_format()
        .map(fret_wgpu::PassTargetKey::new)
        .unwrap_or(target)
}

/// Registers `@fret/liquid-glass` on `renderer` against the effective composition target of
/// `pass` (falling back to `target` when `pass` is `None` or has no SDR conversion surface).
///
/// Returns [`MaterialId(0)`](MaterialId) if the target format is unsupported on `device`.
#[cfg(feature = "backend-wgpu")]
pub fn register_liquid_glass_for_target(
    device: &wgpu::Device,
    renderer: &mut fret_wgpu::WgpuUiRenderer,
    pass: Option<&fret_wgpu::UiPassState>,
    target: fret_wgpu::PassTargetKey,
    config: LiquidGlassBackdropConfig,
) -> MaterialId {
    let effective = pass
        .map(|pass| composition_pass_target(pass, target))
        .unwrap_or(target);
    fret_wgpu::register_liquid_glass_material_for_frame(
        device,
        renderer,
        effective,
        config.blur_radius,
        config.saturation,
        config.padding,
    )
}

/// Tracks target-scoped `@fret/liquid-glass` pipeline registration across frames and GPU device
/// recovery.
#[cfg(feature = "backend-wgpu")]
#[derive(Debug, Clone, Copy, Default)]
pub struct LiquidGlassTargetBinding {
    config: LiquidGlassBackdropConfig,
    target: Option<fret_wgpu::PassTargetKey>,
    material_id: Option<MaterialId>,
}

#[cfg(feature = "backend-wgpu")]
impl LiquidGlassTargetBinding {
    /// Creates an unbound target tracker using `config`.
    #[must_use]
    pub const fn new(config: LiquidGlassBackdropConfig) -> Self {
        Self {
            config,
            target: None,
            material_id: None,
        }
    }

    /// Returns the backdrop configuration used during pipeline registration.
    #[must_use]
    pub const fn config(&self) -> LiquidGlassBackdropConfig {
        self.config
    }

    /// Returns the last [`fret_wgpu::PassTargetKey`] that was registered, if any.
    #[must_use]
    pub const fn registered_target(&self) -> Option<fret_wgpu::PassTargetKey> {
        self.target
    }

    /// Returns the active [`MaterialId`] if `@fret/liquid-glass` is currently registered.
    #[must_use]
    pub const fn material_id(&self) -> Option<MaterialId> {
        self.material_id
    }

    /// Clears cached GPU registration state so the next frame re-registers on a replacement
    /// device after GPU loss or suspension.
    pub fn reset(&mut self) {
        self.target = None;
        self.material_id = None;
    }

    /// Ensures `@fret/liquid-glass` is registered on `gpu` for `target`, skipping redundant
    /// pipeline compilation when `target` is unchanged.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn ensure_registered(
        &mut self,
        gpu: &mut crate::SharedGpuContext,
        target: fret_wgpu::PassTargetKey,
    ) -> MaterialId {
        self.ensure_registered_for_pass(&gpu.device, &mut gpu.renderer, None, target)
    }

    /// Ensures `@fret/liquid-glass` is registered on `renderer` for `pass`'s effective
    /// composition target, skipping redundant compilation when the effective target is unchanged.
    pub fn ensure_registered_for_pass(
        &mut self,
        device: &wgpu::Device,
        renderer: &mut fret_wgpu::WgpuUiRenderer,
        pass: Option<&fret_wgpu::UiPassState>,
        target: fret_wgpu::PassTargetKey,
    ) -> MaterialId {
        let effective = pass
            .map(|pass| composition_pass_target(pass, target))
            .unwrap_or(target);
        if self.target == Some(effective)
            && let Some(id) = self.material_id
            && renderer.material_id(LIQUID_GLASS_MATERIAL) == Some(id)
        {
            return id;
        }
        let id = register_liquid_glass_for_target(device, renderer, None, effective, self.config);
        if id != MaterialId(0) {
            self.target = Some(effective);
            self.material_id = Some(id);
        }
        id
    }
}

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

#[cfg(all(test, feature = "backend-wgpu", not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    fn noop_renderer() -> (wgpu::Device, fret_wgpu::WgpuUiRenderer) {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = wgpu::Backends::NOOP;
        descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&Default::default()))
            .expect("noop wgpu adapter");
        let (device, _queue) = pollster::block_on(adapter.request_device(&Default::default()))
            .expect("noop wgpu device");
        let renderer =
            fret_wgpu::WgpuUiRenderer::new(&device, &adapter).expect("noop wgpu renderer");
        (device, renderer)
    }

    #[test]
    fn composition_pass_target_falls_back_to_explicit_target_when_pass_has_no_sdr_surface() {
        let (_device, renderer) = noop_renderer();
        let pass = renderer.create_pass_state();
        let target = fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
        assert_eq!(pass.sdr_surface_format(), None);
        assert_eq!(composition_pass_target(&pass, target), target);
    }

    #[test]
    fn liquid_glass_target_binding_registers_caches_and_recovers_cleanly() {
        let (device, mut renderer) = noop_renderer();
        let target = fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
        let mut binding = LiquidGlassTargetBinding::new(LiquidGlassBackdropConfig::default());

        let id = binding.ensure_registered_for_pass(&device, &mut renderer, None, target);
        assert_ne!(id, MaterialId(0));
        assert_eq!(binding.material_id(), Some(id));
        assert_eq!(binding.registered_target(), Some(target));
        assert_eq!(renderer.material_id(LIQUID_GLASS_MATERIAL), Some(id));

        // Repeat call on the same target is idempotent.
        let id_again = binding.ensure_registered_for_pass(&device, &mut renderer, None, target);
        assert_eq!(id_again, id);

        // Simulate GPU device loss & recovery with a fresh renderer.
        binding.reset();
        assert_eq!(binding.material_id(), None);
        assert_eq!(binding.registered_target(), None);

        let (replacement_device, mut replacement_renderer) = noop_renderer();
        let recovered_target = fret_wgpu::PassTargetKey::new(wgpu::TextureFormat::Rgba8UnormSrgb);
        let recovered_id = binding.ensure_registered_for_pass(
            &replacement_device,
            &mut replacement_renderer,
            None,
            recovered_target,
        );
        assert_ne!(recovered_id, MaterialId(0));
        assert_eq!(binding.registered_target(), Some(recovered_target));
        assert_eq!(
            replacement_renderer.material_id(LIQUID_GLASS_MATERIAL),
            Some(recovered_id)
        );
    }
}
