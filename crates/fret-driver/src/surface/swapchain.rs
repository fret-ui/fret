use fret_render::{Color, ColorTransfer, Rect, SurfaceMapping};
use fret_wgpu::{PassTargetKey, SdrPresentationAlpha, UiPassState, WgpuUiRenderer};

use super::{GpuError, SharedGpuContext, gpu::checked_surface_configuration, gpu_error};

/// Output color policy for a native presentation.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub enum DisplayColor {
    /// Use standard dynamic range with the surface's SDR transfer behavior.
    #[default]
    Sdr,
    /// Prefer a linear extended-sRGB attachment with unit SDR white, preserving sRGB
    /// primaries and allowing wide-gamut values without requiring HDR headroom.
    WideSdr,
    /// Prefer an extended-linear surface when the adapter and display support it.
    /// `None` uses the platform's SDR white point. `Some` supplies white in nits
    /// on platforms that report absolute luminance.
    Hdr {
        /// Optional reference luminance in nits for displays with absolute calibration.
        paper_white_nits: Option<f32>,
    },
}

/// Window presentation preferences resolved against surface and display capabilities.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct GpuOptions {
    /// Linear background color before target encoding and alpha premultiplication.
    pub clear_color: Color,
    /// Requested swapchain presentation mode.
    pub present_mode: wgpu::PresentMode,
    /// Whether to request a surface alpha mode supporting window transparency.
    pub transparent: bool,
    /// Requested display gamut and dynamic range.
    pub color: DisplayColor,
}

impl GpuOptions {
    /// Sets the clear, presentation, transparency, and display color policy.
    pub const fn new(
        clear_color: Color,
        present_mode: wgpu::PresentMode,
        transparent: bool,
        color: DisplayColor,
    ) -> Self {
        Self {
            clear_color,
            present_mode,
            transparent,
            color,
        }
    }
}

impl Default for GpuOptions {
    fn default() -> Self {
        Self::new(
            Color::BLACK,
            wgpu::PresentMode::AutoVsync,
            false,
            DisplayColor::Sdr,
        )
    }
}

/// Native presentation settings and a low-latency swapchain hint.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct SwapchainPolicy {
    /// Color, transparency, clearing, and presentation preferences for this swapchain.
    pub options: GpuOptions,
    /// The desired frame latency, clamped to 1–3 during configuration.
    pub max_frame_latency: u32,
}

impl Default for SwapchainPolicy {
    fn default() -> Self {
        Self::new(GpuOptions::default())
    }
}

impl SwapchainPolicy {
    /// Uses the normal two-frame latency hint.
    pub const fn new(options: GpuOptions) -> Self {
        Self {
            options,
            max_frame_latency: 2,
        }
    }

    /// Uses one frame of latency for a transient window such as a popup.
    pub const fn transient(options: GpuOptions) -> Self {
        Self {
            options,
            max_frame_latency: 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct SurfaceCalibration {
    white: f32,
    headroom: Option<f32>,
}

impl SurfaceCalibration {
    const SDR: Self = Self {
        white: 1.0,
        headroom: None,
    };

    fn apply(self, pass: &mut UiPassState, config: &wgpu::SurfaceConfiguration) {
        if let Some(headroom) = self.headroom {
            let [width, height] = [config.width as f32, config.height as f32];
            let mapping = SurfaceMapping::new(
                [width, height],
                Rect::new(0.0, 0.0, width, height),
                1.0,
                1.0,
                [0.0; 4],
            );
            pass.set_surface_calibration(mapping.with_hdr_calibration(self.white, headroom));
        } else {
            pass.clear_surface_calibration();
            pass.set_hdr_white_scale(self.white);
        }
    }
}

fn presentation_color(
    caps: &wgpu::SurfaceCapabilities,
    policy: DisplayColor,
    display: &wgpu::DisplayHdrInfo,
) -> Option<(
    wgpu::TextureFormat,
    wgpu::SurfaceColorSpace,
    SurfaceCalibration,
)> {
    use wgpu::{SurfaceColorSpace as Space, SurfaceColorSpaces as Spaces, TextureFormat};

    let extended_linear = caps.format_capabilities.iter().any(|entry| {
        entry.format == TextureFormat::Rgba16Float
            && entry.color_spaces.contains(Spaces::EXTENDED_SRGB_LINEAR)
    });
    if policy == DisplayColor::WideSdr && extended_linear {
        return Some((
            TextureFormat::Rgba16Float,
            Space::ExtendedSrgbLinear,
            SurfaceCalibration::SDR,
        ));
    }
    let reported = display.tone_map_headroom();
    if let DisplayColor::Hdr { paper_white_nits } = policy
        && extended_linear
        && reported.is_none_or(|headroom| headroom > 1.0)
    {
        // One scRGB unit encodes 80 nits on platforms with an absolute white point.
        // On EDR it encodes display-relative SDR white.
        let calibration = display.luminance.map_or(
            SurfaceCalibration {
                white: 1.0,
                headroom: reported,
            },
            |luminance| {
                let valid_white =
                    |white: &f32| white.is_normal() && *white >= f32::MIN_POSITIVE * 80.0;
                let white_nits = paper_white_nits
                    .filter(valid_white)
                    .or(luminance.sdr_white_nits.filter(valid_white))
                    .unwrap_or(80.0);
                let headroom = luminance
                    .max_nits
                    .filter(|nits| nits.is_finite() && *nits > 0.0)
                    .map(|peak| peak / white_nits)
                    .filter(|ratio| ratio.is_finite())
                    .map(|ratio| ratio.max(1.0))
                    .or(reported);
                SurfaceCalibration {
                    white: white_nits / 80.0,
                    headroom,
                }
            },
        );
        return Some((
            TextureFormat::Rgba16Float,
            Space::ExtendedSrgbLinear,
            calibration,
        ));
    }
    let format = caps
        .formats
        .iter()
        .copied()
        .find(|format| format.has_srgb_suffix())
        .or_else(|| {
            caps.formats
                .iter()
                .copied()
                .find(|format| *format != TextureFormat::Rgba16Float)
        })?;
    Some((format, Space::Auto, SurfaceCalibration::SDR))
}

/// Selects a configuration and paper-white scale for a physical pixel extent with default latency.
pub fn config_from_capabilities(
    caps: &wgpu::SurfaceCapabilities,
    size: [u32; 2],
    limit: u32,
    options: GpuOptions,
    display: &wgpu::DisplayHdrInfo,
) -> Option<(wgpu::SurfaceConfiguration, f32)> {
    config_from_capabilities_with_policy(caps, size, limit, SwapchainPolicy::new(options), display)
}

/// Selects a compatible format, display color space, present mode, and latency hint.
pub fn config_from_capabilities_with_policy(
    caps: &wgpu::SurfaceCapabilities,
    size: [u32; 2],
    limit: u32,
    policy: SwapchainPolicy,
    display: &wgpu::DisplayHdrInfo,
) -> Option<(wgpu::SurfaceConfiguration, f32)> {
    calibrated_configuration(caps, size, limit, policy, display)
        .map(|(config, calibration)| (config, calibration.white))
}

fn premultiplied_alpha_mode(caps: &wgpu::SurfaceCapabilities) -> Option<wgpu::CompositeAlphaMode> {
    use wgpu::CompositeAlphaMode as Alpha;
    [Alpha::PreMultiplied, Alpha::Inherit]
        .into_iter()
        .find(|mode| caps.alpha_modes.contains(mode))
}

fn calibrated_configuration(
    caps: &wgpu::SurfaceCapabilities,
    size: [u32; 2],
    limit: u32,
    policy: SwapchainPolicy,
    display: &wgpu::DisplayHdrInfo,
) -> Option<(wgpu::SurfaceConfiguration, SurfaceCalibration)> {
    use wgpu::{CompositeAlphaMode as Alpha, PresentMode};

    let SwapchainPolicy {
        options,
        max_frame_latency,
    } = policy;
    let [width, height] = size.map(|axis| axis.min(limit));
    let (format, color_space, calibration) = presentation_color(caps, options.color, display)?;
    if limit == 0
        || caps.present_modes.is_empty()
        || !caps.usages.contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
    {
        return None;
    }
    let present_mode = match options.present_mode {
        mode @ (PresentMode::AutoVsync | PresentMode::AutoNoVsync) => mode,
        mode if caps.present_modes.contains(&mode) => mode,
        _ => PresentMode::AutoVsync,
    };
    let alpha_mode = if options.transparent {
        premultiplied_alpha_mode(caps)?
    } else {
        Alpha::Auto
    };
    Some((
        wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            color_space,
            width: width.max(1),
            height: height.max(1),
            present_mode,
            desired_maximum_frame_latency: max_frame_latency.clamp(1, 3),
            alpha_mode,
            view_formats: Vec::new(),
        },
        calibration,
    ))
}

fn unorm_srgb_view(format: wgpu::TextureFormat) -> Option<wgpu::TextureFormat> {
    use wgpu::TextureFormat as Format;
    matches!(format, Format::Rgba8Unorm | Format::Bgra8Unorm).then(|| format.add_srgb_suffix())
}

fn select_srgb_view(
    config: &mut wgpu::SurfaceConfiguration,
    supported: impl FnOnce(wgpu::TextureFormat) -> bool,
) {
    if presentation_alpha(config) == SdrPresentationAlpha::Opaque
        && let Some(format) = unorm_srgb_view(config.format).filter(|format| supported(*format))
    {
        config.view_formats.push(format);
    }
}

fn presentation_alpha(config: &wgpu::SurfaceConfiguration) -> SdrPresentationAlpha {
    use wgpu::CompositeAlphaMode as Alpha;
    match config.alpha_mode {
        Alpha::PreMultiplied | Alpha::Inherit => SdrPresentationAlpha::Premultiplied,
        _ => SdrPresentationAlpha::Opaque,
    }
}

/// Encodes and premultiplies the clear color, scaling extended-linear RGB by paper white.
pub fn window_clear(
    color: Color,
    format: wgpu::TextureFormat,
    extended_linear: bool,
    white: f32,
) -> wgpu::Color {
    let encode = |channel: f32| {
        let channel = f64::from(channel);
        let encoded = if extended_linear {
            channel * f64::from(white)
        } else if format.has_srgb_suffix() {
            channel
        } else {
            let channel = channel.clamp(0.0, 1.0);
            if channel <= 0.0031308 {
                12.92 * channel
            } else {
                1.055 * channel.powf(1.0 / 2.4) - 0.055
            }
        };
        encoded * f64::from(color.a)
    };
    wgpu::Color {
        r: encode(color.r),
        g: encode(color.g),
        b: encode(color.b),
        a: f64::from(color.a),
    }
}

/// Creates UI pass state with glyph transfer and output encoding for a native target.
pub fn native_pass(
    renderer: &WgpuUiRenderer,
    format: wgpu::TextureFormat,
    extended_linear: bool,
    white: f32,
) -> UiPassState {
    let mut pass = renderer.create_pass_state();
    pass.set_glyph_display_transfer(ColorTransfer::Srgb);
    if extended_linear {
        pass.set_hdr_white_scale(white);
    } else if !format.has_srgb_suffix() {
        pass.set_target_encoding(ColorTransfer::Srgb);
    }
    pass
}

fn presentation_pass(
    renderer: &WgpuUiRenderer,
    config: &wgpu::SurfaceConfiguration,
    calibration: SurfaceCalibration,
) -> UiPassState {
    let srgb_view = config
        .view_formats
        .contains(&config.format.add_srgb_suffix());
    let extended_linear = config.color_space == wgpu::SurfaceColorSpace::ExtendedSrgbLinear;
    let mut pass = renderer
        .create_sdr_surface_pass_state_with_alpha(
            config.format,
            [config.width, config.height],
            srgb_view,
            presentation_alpha(config),
        )
        .unwrap_or_else(|| {
            native_pass(renderer, config.format, extended_linear, calibration.white)
        });
    calibration.apply(&mut pass, config);
    pass
}

fn presentation_clear(
    color: Color,
    config: &wgpu::SurfaceConfiguration,
    sdr_format: Option<wgpu::TextureFormat>,
    white: f32,
) -> wgpu::Color {
    let format = sdr_format.unwrap_or(config.format);
    let extended_linear = config.color_space == wgpu::SurfaceColorSpace::ExtendedSrgbLinear
        || sdr_format == Some(wgpu::TextureFormat::Rgba16Float);
    window_clear(color, format, extended_linear, white)
}

/// Configured swapchain and rendering state retained for one window.
#[derive(Debug)]
#[non_exhaustive]
pub struct WindowGpu {
    /// UI pass calibrated to the current presentation target.
    pub pass: UiPassState,
    /// Owned presentation surface from which frame textures are acquired.
    pub surface: wgpu::Surface<'static>,
    /// Active swapchain dimensions, format, and presentation settings.
    pub config: wgpu::SurfaceConfiguration,
    /// Premultiplied clear value encoded for the configured target.
    pub clear_color: wgpu::Color,
    /// Linear scale applied to SDR reference white on this target.
    pub paper_white: f32,
    #[cfg(not(target_arch = "wasm32"))]
    resize_cache: ResizeCache,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Debug, Clone, Copy)]
enum ResizeCache {
    Current(SwapchainPolicy, SurfaceCalibration),
    RecheckDisplay,
    Unconfigured,
}

#[cfg(not(target_arch = "wasm32"))]
impl ResizeCache {
    fn recheck_display(&mut self) {
        // Moving must never cancel a pending backend recovery.
        if !matches!(self, Self::Unconfigured) {
            *self = Self::RecheckDisplay;
        }
    }

    fn configure_if_needed(
        &mut self,
        current: &wgpu::SurfaceConfiguration,
        next: &wgpu::SurfaceConfiguration,
        configure: impl FnOnce() -> Result<bool, GpuError>,
    ) -> Result<bool, GpuError> {
        if !matches!(self, Self::Unconfigured) && current == next {
            return Ok(true);
        }
        // A failed configure can leave the backend without the old swapchain.
        *self = Self::Unconfigured;
        configure()
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn resize_configuration(
    current: &wgpu::SurfaceConfiguration,
    size: [u32; 2],
    limit: u32,
    policy: SwapchainPolicy,
    cached: ResizeCache,
    select: impl FnOnce() -> Result<(wgpu::SurfaceConfiguration, SurfaceCalibration), GpuError>,
) -> Result<Option<(wgpu::SurfaceConfiguration, SurfaceCalibration)>, GpuError> {
    let ResizeCache::Current(old, calibration) = cached else {
        return select().map(Some);
    };
    if old != policy {
        return select().map(Some);
    }
    let [width, height] = size.map(|axis| axis.min(limit).max(1));
    if [width, height] == [current.width, current.height] {
        return Ok(None);
    }
    // Extent alone can change which display covers most of an HDR window.
    if matches!(policy.options.color, DisplayColor::Hdr { .. }) {
        return select().map(Some);
    }
    Ok(Some((
        wgpu::SurfaceConfiguration {
            width,
            height,
            ..current.clone()
        },
        calibration,
    )))
}

impl WindowGpu {
    /// Target of the native UI pass, before any final SDR presentation blit.
    pub fn composition_target(&self) -> fret_wgpu::PassTargetKey {
        fret_wgpu::PassTargetKey::new(self.pass.sdr_surface_format().unwrap_or(self.config.format))
    }

    /// Reconfigures a native swapchain after all acquired textures have been released.
    /// Publishes the new configuration and calibration only after validation succeeds.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn reconfigure(
        &mut self,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        policy: SwapchainPolicy,
    ) -> Result<bool, GpuError> {
        self.invalidate_configuration();
        self.resize(gpu, size, policy)
    }

    /// Rechecks display capabilities and calibration on the next resize without
    /// forcing a compatible swapchain to idle.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn invalidate_display(&mut self) {
        self.resize_cache.recheck_display();
    }

    /// Forces backend configuration on the next resize, even at the same extent.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn invalidate_configuration(&mut self) {
        self.resize_cache = ResizeCache::Unconfigured;
    }

    /// Applies a coalesced extent change, retaining a compatible presentation configuration.
    /// Use [Self::reconfigure] for outdated or suboptimal surfaces, even at the same extent.
    /// Returns false on device loss.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn resize(
        &mut self,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        policy: SwapchainPolicy,
    ) -> Result<bool, GpuError> {
        if gpu.errors.is_lost() {
            return Ok(false);
        }
        let Some((config, calibration)) = resize_configuration(
            &self.config,
            size,
            gpu.device.limits().max_texture_dimension_2d,
            policy,
            self.resize_cache,
            || select_configuration(&self.surface, gpu, size, policy),
        )?
        else {
            return Ok(true);
        };
        if !self
            .resize_cache
            .configure_if_needed(&self.config, &config, || {
                pollster::block_on(checked_surface_configuration(
                    &gpu.device,
                    &gpu.errors,
                    || {
                        self.surface.configure(&gpu.device, &config);
                    },
                ))
            })?
        {
            return Ok(false);
        }
        if self.config.format != config.format
            || self.config.color_space != config.color_space
            || self.config.view_formats != config.view_formats
            || presentation_alpha(&self.config) != presentation_alpha(&config)
        {
            self.pass = presentation_pass(&gpu.renderer, &config, calibration);
        } else {
            calibration.apply(&mut self.pass, &config);
            self.pass
                .set_sdr_surface_extent([config.width, config.height]);
        }
        self.clear_color = presentation_clear(
            policy.options.clear_color,
            &config,
            self.pass.sdr_surface_format(),
            calibration.white,
        );
        self.paper_white = calibration.white;
        self.config = config;
        self.resize_cache = ResizeCache::Current(policy, calibration);
        Ok(true)
    }

    /// Stages backdrop uniforms and records the window in the same encoder as its uploads.
    /// Call within [`fret_wgpu::StagingUploadToken::submit_with_recording`] and acknowledge the
    /// layer prepass after validating submission acceptance.
    pub fn record_staged<'state>(
        renderer: &WgpuUiRenderer,
        state: fret_wgpu::StagedRecording<'state>,
        upload: fret_wgpu::FrameRingUpload<'_>,
        texture: &wgpu::Texture,
        clear_color: wgpu::Color,
        mut slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<fret_wgpu::LayerPrepass<'state>, fret_wgpu::RenderError> {
        let extent = [texture.width(), texture.height()];
        let (encoder, ring) = upload.into_parts();
        let layers = state.prepare_layers_ring(
            renderer,
            fret_wgpu::FrameRingUpload::new(encoder, ring),
            fret_wgpu::LayerPrepassConfig::new(
                extent,
                fret_wgpu::BackdropSource::Clear(clear_color),
            )
            .with_slots(&mut slots),
        )?;
        ring.finish(encoder)?;
        renderer.render_screen_to_texture_with_slots(
            layers.state(),
            encoder,
            texture,
            clear_color,
            slots,
        )?;
        Ok(layers)
    }

    /// Records layer prepasses and the main pass. Use [`super::RenderSlots::same_pass_callback`]
    /// to dispatch only opt-in bindings during backdrop capture. A raw callback must
    /// inspect `RenderSlotCall::backdrop_prefix()` to opt out of replay itself.
    pub fn record(
        &mut self,
        renderer: &WgpuUiRenderer,
        encoder: &mut wgpu::CommandEncoder,
        texture: &wgpu::Texture,
        slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
    ) -> Result<(), fret_wgpu::RenderError> {
        record_window_frame(
            renderer,
            &mut self.pass,
            encoder,
            texture,
            self.clear_color,
            slots,
        )
    }

    /// Configures the given pixel extent with default latency. Device loss returns `Ok(None)`.
    pub fn new(
        surface: wgpu::Surface<'static>,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        options: GpuOptions,
    ) -> Result<Option<Self>, GpuError> {
        Self::new_with_policy(surface, gpu, size, SwapchainPolicy::new(options))
    }

    /// Configures a native swapchain synchronously. If validation cannot finish on the
    /// first poll, this returns an error directing the caller to [`Self::new_with_policy_async`].
    #[cfg(not(target_arch = "wasm32"))]
    pub fn new_with_policy(
        surface: wgpu::Surface<'static>,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        policy: SwapchainPolicy,
    ) -> Result<Option<Self>, GpuError> {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };

        let operation = Self::new_with_policy_async(surface, gpu, size, policy);
        match std::pin::pin!(operation).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(gpu_error(
                "surface configuration requires WindowGpu::new_with_policy_async",
            )),
        }
    }

    /// Configures the browser surface without waiting for validation. The host's
    /// uncaptured-error observer receives asynchronous errors. Use [`Self::new_with_policy_async`]
    /// to await validation before acquiring a texture. Device loss returns `Ok(None)`.
    #[cfg(target_arch = "wasm32")]
    pub fn new_with_policy(
        surface: wgpu::Surface<'static>,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        policy: SwapchainPolicy,
    ) -> Result<Option<Self>, GpuError> {
        if gpu.errors.is_lost() {
            return Ok(None);
        }
        let (config, calibration) = select_configuration(&surface, gpu, size, policy)?;
        surface.configure(&gpu.device, &config);
        Ok(gpu
            .errors
            .if_live(|| Self::configured(surface, gpu, config, calibration, policy)))
    }

    /// Configures a swapchain with the default latency, awaiting backend validation.
    pub async fn new_async(
        surface: wgpu::Surface<'static>,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        options: GpuOptions,
    ) -> Result<Option<Self>, GpuError> {
        Self::new_with_policy_async(surface, gpu, size, SwapchainPolicy::new(options)).await
    }

    /// Configures a swapchain and resolves validation and allocation errors before acquiring.
    pub async fn new_with_policy_async(
        surface: wgpu::Surface<'static>,
        gpu: &SharedGpuContext,
        size: [u32; 2],
        policy: SwapchainPolicy,
    ) -> Result<Option<Self>, GpuError> {
        if gpu.errors.is_lost() {
            return Ok(None);
        }
        let (config, calibration) = select_configuration(&surface, gpu, size, policy)?;
        if !checked_surface_configuration(&gpu.device, &gpu.errors, || {
            surface.configure(&gpu.device, &config);
        })
        .await?
        {
            return Ok(None);
        }
        Ok(Some(Self::configured(
            surface,
            gpu,
            config,
            calibration,
            policy,
        )))
    }

    fn configured(
        surface: wgpu::Surface<'static>,
        gpu: &SharedGpuContext,
        config: wgpu::SurfaceConfiguration,
        calibration: SurfaceCalibration,
        policy: SwapchainPolicy,
    ) -> Self {
        let pass = presentation_pass(&gpu.renderer, &config, calibration);
        let clear_color = presentation_clear(
            policy.options.clear_color,
            &config,
            pass.sdr_surface_format(),
            calibration.white,
        );
        Self {
            pass,
            surface,
            config,
            clear_color,
            paper_white: calibration.white,
            #[cfg(not(target_arch = "wasm32"))]
            resize_cache: ResizeCache::Current(policy, calibration),
        }
    }
}

fn select_configuration(
    surface: &wgpu::Surface<'_>,
    gpu: &SharedGpuContext,
    size: [u32; 2],
    policy: SwapchainPolicy,
) -> Result<(wgpu::SurfaceConfiguration, SurfaceCalibration), GpuError> {
    let caps = surface.get_capabilities(&gpu.adapter);
    if policy.options.transparent && premultiplied_alpha_mode(&caps).is_none() {
        return Err(gpu_error(
            "transparent surface requires premultiplied or inherited alpha",
        ));
    }
    let display = if matches!(policy.options.color, DisplayColor::Hdr { .. }) {
        surface.display_hdr_info(&gpu.adapter)
    } else {
        wgpu::DisplayHdrInfo::default()
    };
    let (mut config, calibration) = calibrated_configuration(
        &caps,
        size,
        gpu.device.limits().max_texture_dimension_2d,
        policy,
        &display,
    )
    .ok_or_else(|| gpu_error("window surface unsupported by shared adapter"))?;
    select_srgb_view(&mut config, |format| {
        gpu.adapter
            .get_downlevel_capabilities()
            .flags
            .contains(wgpu::DownlevelFlags::SURFACE_VIEW_FORMATS)
            && gpu
                .renderer
                .validate_target(PassTargetKey::new(format))
                .is_ok()
    });
    Ok((config, calibration))
}

pub(super) fn record_window_frame(
    renderer: &WgpuUiRenderer,
    state: &mut UiPassState,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    clear_color: wgpu::Color,
    mut slots: impl for<'pass> FnMut(fret_wgpu::RenderSlotCall, &mut wgpu::RenderPass<'pass>),
) -> Result<(), fret_wgpu::RenderError> {
    let extent = [texture.width(), texture.height()];
    renderer.prepare_layers_with(
        state,
        encoder,
        fret_wgpu::LayerPrepassConfig::new(extent, fret_wgpu::BackdropSource::Clear(clear_color))
            .with_slots(&mut slots),
    )?;
    renderer.render_screen_to_texture_with_slots(state, encoder, texture, clear_color, slots)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{
        CompositeAlphaMode as Alpha, PresentMode, SurfaceColorSpace as Space,
        SurfaceColorSpaces as Spaces, TextureFormat as Format,
    };

    fn capabilities() -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats: vec![Format::Bgra8Unorm, Format::Bgra8UnormSrgb],
            format_capabilities: vec![
                wgpu::SurfaceFormatCapabilities {
                    format: Format::Bgra8UnormSrgb,
                    color_spaces: Spaces::SRGB,
                },
                wgpu::SurfaceFormatCapabilities {
                    format: Format::Rgba16Float,
                    color_spaces: Spaces::EXTENDED_SRGB | Spaces::EXTENDED_SRGB_LINEAR,
                },
            ],
            present_modes: vec![PresentMode::Fifo],
            alpha_modes: vec![Alpha::PreMultiplied],
            usages: wgpu::TextureUsages::RENDER_ATTACHMENT,
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn extent_only_resize_skips_coalesced_extents_and_refreshes_on_invalidation() {
        let policy = SwapchainPolicy::default();
        let (config, _) = calibrated_configuration(
            &capabilities(),
            [4096, 600],
            4096,
            policy,
            &Default::default(),
        )
        .unwrap();
        let calibration = SurfaceCalibration {
            white: 1.5,
            headroom: Some(3.),
        };
        let cached = ResizeCache::Current(policy, calibration);
        let resize = |size| {
            resize_configuration(&config, size, 4096, policy, cached, || {
                panic!("extent-only capability query")
            })
            .unwrap()
        };
        for size in [[4096, 600], [8192, 600]] {
            assert!(resize(size).is_none());
        }
        let (grown, retained) = resize([4096, 640]).unwrap();
        assert_eq!(retained, calibration);
        assert_eq!(
            grown,
            wgpu::SurfaceConfiguration {
                height: 640,
                ..config.clone()
            }
        );
        let mut hdr = policy;
        hdr.options.color = DisplayColor::Hdr {
            paper_white_nits: None,
        };
        let mut transparent = policy;
        transparent.options.transparent = true;
        let mut immediate = policy;
        immediate.options.present_mode = PresentMode::Immediate;
        for (next, cache) in [
            (policy, ResizeCache::Unconfigured),
            (hdr, cached),
            (transparent, cached),
            (immediate, cached),
            (SwapchainPolicy::transient(policy.options), cached),
        ] {
            let refreshed = resize_configuration(&config, [4096, 600], 4096, next, cache, || {
                Ok((config.clone(), SurfaceCalibration::SDR))
            })
            .unwrap()
            .unwrap();
            assert_eq!(refreshed.1, SurfaceCalibration::SDR);
        }
    }

    #[test]
    fn unorm_swapchain_requests_a_compatible_view_only_with_backend_support() {
        let mut caps = capabilities();
        for format in [
            Format::Bgra8Unorm,
            Format::Rgba8Unorm,
            Format::Bgra8UnormSrgb,
        ] {
            caps.formats = vec![format];
            let (mut config, _) = config_from_capabilities(
                &caps,
                [800, 600],
                4096,
                GpuOptions::default(),
                &wgpu::DisplayHdrInfo::default(),
            )
            .unwrap();
            assert_eq!(config.format, format);
            select_srgb_view(&mut config, |_| false);
            assert!(config.view_formats.is_empty());
            select_srgb_view(&mut config, |view| view.has_srgb_suffix());
            assert_eq!(
                config.view_formats.as_slice(),
                if format.has_srgb_suffix() {
                    None
                } else {
                    Some(format.add_srgb_suffix())
                }
                .as_slice()
            );
        }
    }

    #[test]
    fn unorm_clear_matches_the_composition_attachment_and_alpha_mode() {
        let mut caps = capabilities();
        caps.formats = vec![Format::Bgra8Unorm];
        let (mut config, _) = config_from_capabilities(
            &caps,
            [800, 600],
            4096,
            GpuOptions::default(),
            &wgpu::DisplayHdrInfo::default(),
        )
        .unwrap();
        let color = Color::from_linear(0.25, 0.5, 1.0, 0.5);
        let expected = wgpu::Color {
            r: 0.125,
            g: 0.25,
            b: 0.5,
            a: 0.5,
        };
        for (mode, alpha, format) in [
            (
                Alpha::Opaque,
                SdrPresentationAlpha::Opaque,
                Format::Bgra8UnormSrgb,
            ),
            (
                Alpha::PreMultiplied,
                SdrPresentationAlpha::Premultiplied,
                Format::Rgba16Float,
            ),
            (
                Alpha::Inherit,
                SdrPresentationAlpha::Premultiplied,
                Format::Rgba16Float,
            ),
        ] {
            config.alpha_mode = mode;
            config.view_formats.clear();
            select_srgb_view(&mut config, |_| true);
            assert_eq!(presentation_alpha(&config), alpha);
            assert_eq!(
                config.view_formats.as_slice(),
                format.has_srgb_suffix().then_some(format).as_slice()
            );
            assert_eq!(
                presentation_clear(color, &config, Some(format), 1.0),
                expected
            );
        }
    }

    #[test]
    fn wide_sdr_keeps_linear_srgb_colors_and_falls_back_without_extended_linear_support() {
        let mut caps = capabilities();
        let options = GpuOptions {
            color: DisplayColor::WideSdr,
            ..Default::default()
        };
        let display = wgpu::DisplayHdrInfo::default();
        let (wide, white) =
            config_from_capabilities(&caps, [800, 600], 4096, options, &display).unwrap();
        assert_eq!(
            (wide.format, wide.color_space, white),
            (Format::Rgba16Float, Space::ExtendedSrgbLinear, 1.0)
        );
        let clear = window_clear(
            Color::from_linear(0.75, 0.25, 0.0, 0.5),
            wide.format,
            wide.color_space == Space::ExtendedSrgbLinear,
            white,
        );
        assert_eq!(
            [clear.r, clear.g, clear.b, clear.a],
            [0.375, 0.125, 0.0, 0.5]
        );
        caps.format_capabilities[1].color_spaces = Spaces::EXTENDED_SRGB | Spaces::DISPLAY_P3;
        let (fallback, white) =
            config_from_capabilities(&caps, [800, 600], 4096, options, &display).unwrap();
        assert_eq!(
            (fallback.format, fallback.color_space, white),
            (Format::Bgra8UnormSrgb, Space::Auto, 1.0)
        );
    }

    #[test]
    fn swapchain_policy_clamps_latency_extent_and_unsupported_present_modes() {
        let caps = capabilities();
        let display = wgpu::DisplayHdrInfo::default();
        let options = GpuOptions {
            transparent: true,
            present_mode: PresentMode::Immediate,
            ..Default::default()
        };
        assert_eq!(SwapchainPolicy::default().max_frame_latency, 2);
        assert_eq!(SwapchainPolicy::transient(options).max_frame_latency, 1);
        for (requested, expected) in [(0, 1), (1, 1), (2, 2), (3, 3), (u32::MAX, 3)] {
            let policy = SwapchainPolicy {
                max_frame_latency: requested,
                options,
            };
            let (config, _) =
                config_from_capabilities_with_policy(&caps, [0, 5000], 1024, policy, &display)
                    .unwrap();
            assert_eq!(config.desired_maximum_frame_latency, expected);
            assert_eq!((config.width, config.height), (1, 1024));
            assert_eq!(config.present_mode, PresentMode::AutoVsync);
            assert_eq!(config.alpha_mode, Alpha::PreMultiplied);
        }
        assert!(
            config_from_capabilities(
                &wgpu::SurfaceCapabilities::default(),
                [800, 600],
                4096,
                options,
                &display
            )
            .is_none()
        );
    }

    #[test]
    fn transparent_swapchain_selects_a_premultiplied_compatible_alpha_mode() {
        let mut caps = capabilities();
        let options = GpuOptions {
            transparent: true,
            ..Default::default()
        };
        let config = |caps: &wgpu::SurfaceCapabilities| {
            config_from_capabilities(
                caps,
                [800, 600],
                4096,
                options,
                &wgpu::DisplayHdrInfo::default(),
            )
        };
        caps.alpha_modes = vec![Alpha::PostMultiplied, Alpha::Inherit, Alpha::PreMultiplied];
        assert_eq!(config(&caps).unwrap().0.alpha_mode, Alpha::PreMultiplied);
        caps.alpha_modes.pop();
        assert_eq!(config(&caps).unwrap().0.alpha_mode, Alpha::Inherit);
        caps.alpha_modes.pop();
        assert!(config(&caps).is_none());
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn hdr_resize_and_moves_refresh_white_without_reconfiguring_compatible_surfaces() {
        let caps = capabilities();
        let policy = SwapchainPolicy::new(GpuOptions {
            color: DisplayColor::Hdr {
                paper_white_nits: None,
            },
            clear_color: Color::WHITE,
            ..Default::default()
        });
        let select = |size, nits| {
            let display = wgpu::DisplayHdrInfo {
                luminance: Some(wgpu::DisplayLuminance {
                    max_nits: Some(800.),
                    sdr_white_nits: Some(nits),
                    ..Default::default()
                }),
                ..Default::default()
            };
            calibrated_configuration(&caps, size, 4096, policy, &display).unwrap()
        };
        let (mut current, initial) = select([800, 600], 160.);
        let mut cache = ResizeCache::Current(policy, initial);
        let mut configures = 0;
        for (moved, nits) in [(false, 200.), (true, 200.), (true, 160.)] {
            if moved {
                cache.recheck_display();
            }
            let size = [900, 600];
            let (next, calibration) =
                resize_configuration(&current, size, 4096, policy, cache, || {
                    Ok(select(size, nits))
                })
                .unwrap()
                .unwrap();
            cache
                .configure_if_needed(&current, &next, || {
                    configures += 1;
                    Ok(true)
                })
                .unwrap();
            assert_eq!(configures, 1, "only the extent change needs a configure");
            assert_eq!(calibration.white, nits / 80.);
            assert_eq!(calibration.headroom, Some(800. / nits));
            let clear =
                presentation_clear(policy.options.clear_color, &next, None, calibration.white);
            assert_eq!(clear.r, f64::from(nits / 80.));
            current = next;
            cache = ResizeCache::Current(policy, calibration);
        }
        cache = ResizeCache::Unconfigured;
        cache.recheck_display();
        cache
            .configure_if_needed(&current, &current, || {
                configures += 1;
                Ok(true)
            })
            .unwrap();
        assert_eq!(configures, 2);
    }

    #[test]
    fn hdr_peak_is_relative_to_the_selected_white_and_wide_sdr_stays_uncalibrated() {
        let caps = capabilities();
        let mut display = wgpu::DisplayHdrInfo {
            luminance: Some(wgpu::DisplayLuminance {
                max_nits: Some(800.0),
                sdr_white_nits: Some(160.0),
                ..Default::default()
            }),
            ..Default::default()
        };
        let hdr = |paper_white_nits| DisplayColor::Hdr { paper_white_nits };
        let color = |policy, display: &wgpu::DisplayHdrInfo| {
            presentation_color(&caps, policy, display).unwrap()
        };
        let extended = |white, headroom| {
            (
                Format::Rgba16Float,
                Space::ExtendedSrgbLinear,
                SurfaceCalibration { white, headroom },
            )
        };
        assert_eq!(color(hdr(None), &display), extended(2.0, Some(5.0)));
        assert_eq!(color(hdr(Some(200.0)), &display), extended(2.5, Some(4.0)));
        assert_eq!(
            color(hdr(Some(f32::NAN)), &display),
            extended(2.0, Some(5.0))
        );
        assert_eq!(color(DisplayColor::WideSdr, &display), extended(1.0, None));
        display.luminance.as_mut().unwrap().max_nits = None;
        assert_eq!(color(hdr(None), &display), extended(2.0, None));
        display.luminance = None;
        display.headroom = Some(wgpu::DisplayHeadroom {
            current: Some(3.0),
            ..Default::default()
        });
        assert_eq!(color(hdr(Some(200.0)), &display), extended(1.0, Some(3.0)));
        display.headroom.as_mut().unwrap().current = Some(1.0);
        assert_eq!(
            color(hdr(None), &display),
            (Format::Bgra8UnormSrgb, Space::Auto, SurfaceCalibration::SDR)
        );
    }
}
