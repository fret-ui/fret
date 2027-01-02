use fret_core::{NodeId, UiScalePolicy, UiScaleSnap, UiTree, layout::Edges};
use fret_data::{
    Breakpoints, ColorScheme, DataStore, SurfaceEnvironment, frame::SurfaceFrameInput,
    i18n::document_direction,
};
use fret_render::{DrawList, FontResolver, Rect, SurfaceMapping, UiSurface};
use fret_wgpu::{
    FrameStats, PassTargetKey, PrepareConfig, RenderError, UiPassState, UiRenderPass,
    WgpuUiRenderer, debug_labels,
};

/// Host accessibility, density, locale, and theme preferences forwarded into [`SurfaceEnvironment`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub struct BevySurfacePreferences {
    /// Explicit light or dark palette preference, if supplied.
    pub color_scheme: Option<ColorScheme>,
    /// Whether the host requests increased contrast.
    pub high_contrast: bool,
    /// Whether the host requests reduced translucency.
    pub reduced_transparency: bool,
    /// Explicit motion preference, if supplied.
    pub reduced_motion: Option<bool>,
    /// Accessible text size multiplier, independent of DPI and UI zoom.
    pub font_scale: f32,
    /// Logical density for `dp` and `$view.hud_scale`.
    pub hud_scale: f32,
    /// Occlusion measured upward from the viewport's bottom edge in logical pixels.
    pub keyboard_inset_bottom: f32,
    /// Whether the host reports a coarse primary pointing device on this surface.
    pub pointer_coarse: bool,
    /// Logical width thresholds for responsive `$env.bp` queries.
    pub breakpoints: Breakpoints,
    /// Optional BCP 47 system locale tag (for example `"en-US"` or `"ar-EG"`).
    pub locale: Option<String>,
}

impl Default for BevySurfacePreferences {
    fn default() -> Self {
        Self {
            color_scheme: None,
            high_contrast: false,
            reduced_transparency: false,
            reduced_motion: None,
            font_scale: 1.0,
            hud_scale: 1.0,
            keyboard_inset_bottom: 0.0,
            pointer_coarse: false,
            breakpoints: Breakpoints::default(),
            locale: None,
        }
    }
}

impl BevySurfacePreferences {
    /// Applies caller overrides and returns the updated preferences.
    #[must_use]
    pub fn with(mut self, edit: impl FnOnce(&mut Self)) -> Self {
        edit(&mut self);
        self
    }

    /// Combines these preferences with a resolved [`SurfaceMapping`] into a [`SurfaceEnvironment`].
    pub fn surface_environment(&self, mapping: SurfaceMapping) -> SurfaceEnvironment {
        SurfaceEnvironment::for_mapping(mapping)
            .with_hud_scale(self.hud_scale)
            .with_font_scale(self.font_scale)
            .with_breakpoints(self.breakpoints)
            .with(|env| {
                env.color_scheme = self.color_scheme;
                env.high_contrast = self.high_contrast;
                env.reduced_transparency = self.reduced_transparency;
                env.reduced_motion = self.reduced_motion;
                env.keyboard_inset_bottom = self.keyboard_inset_bottom;
                env.pointer_coarse = self.pointer_coarse;
                env.hdr_headroom = mapping.hdr_headroom();
                env.sdr_white_scale = mapping.sdr_white_scale();
            })
    }
}

/// Physical camera geometry and display calibration for a screen-space Fret surface.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct BevyViewport {
    /// Width and height of the attachment view being rendered, in pixels.
    pub attachment_size: [u32; 2],
    /// Physical content rectangle within the attachment.
    pub content: Rect,
    /// Host DPI scale for surface queries.
    pub dpi: f32,
    /// Physical pixels per logical Fret pixel.
    pub scale: f32,
    /// Insets from the attachment edges, in left, right, top, bottom order.
    pub safe_insets: [f32; 4],
    /// Linear attachment units per SDR paper white.
    pub sdr_white_scale: f32,
    /// Display peak divided by SDR paper white.
    pub hdr_headroom: f32,
}

impl Default for BevyViewport {
    fn default() -> Self {
        Self::new([0, 0], 1.0)
    }
}

impl BevyViewport {
    /// Uses the full attachment at the given DPI and UI scale, with unit paper white and headroom.
    pub fn new(attachment_size: [u32; 2], scale: f32) -> Self {
        let [width, height] = attachment_size.map(|extent| extent as f32);
        Self {
            attachment_size,
            content: Rect::new(0.0, 0.0, width, height),
            dpi: scale,
            scale,
            safe_insets: [0.0; 4],
            sdr_white_scale: 1.0,
            hdr_headroom: 1.0,
        }
    }

    /// Resolves the physical content rectangle and UI scale using a [`UiScalePolicy`] and
    /// [`UiScaleSnap`] (for example, [`UiScalePolicy::ContainAspect`] with [`UiScaleSnap::Integer`]
    /// for pixel-art HUDs).
    ///
    /// `safe_insets` are measured in physical pixels in `[left, right, top, bottom]` order.
    pub fn from_scale_policy(
        attachment_size: [u32; 2],
        dpi: f32,
        zoom: f32,
        policy: UiScalePolicy,
        snap: UiScaleSnap,
        safe_insets: [f32; 4],
    ) -> Self {
        let mapping = policy.resolve(
            attachment_size.map(|extent| extent as f32),
            dpi,
            zoom,
            snap,
            Edges {
                left: safe_insets[0],
                right: safe_insets[1],
                top: safe_insets[2],
                bottom: safe_insets[3],
            },
        );
        Self {
            attachment_size,
            content: mapping.physical_content_rect(),
            dpi: mapping.dpi(),
            scale: mapping.scale(),
            safe_insets,
            sdr_white_scale: 1.0,
            hdr_headroom: 1.0,
        }
    }

    /// Projects the camera geometry and HDR calibration into Fret's shared coordinate system.
    pub fn mapping(self) -> SurfaceMapping {
        let Self {
            attachment_size,
            content,
            dpi,
            scale,
            safe_insets,
            sdr_white_scale,
            hdr_headroom,
        } = self;
        SurfaceMapping::new(
            attachment_size.map(|extent| extent as f32),
            content,
            dpi,
            scale,
            safe_insets,
        )
        .with_hdr_calibration(sdr_white_scale, hdr_headroom)
    }

    /// Builds a [`SurfaceEnvironment`] carrying this viewport's mapping, safe area, HDR
    /// calibration, and the supplied host preferences.
    pub fn surface_environment(self, preferences: &BevySurfacePreferences) -> SurfaceEnvironment {
        preferences.surface_environment(self.mapping())
    }
}

/// The validated pipeline key and surface mapping of a caller-owned view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BevyViewTarget {
    key: PassTargetKey,
    mapping: SurfaceMapping,
    attachment_size: [u32; 2],
}

impl BevyViewTarget {
    /// Returns the key used for preparation and compatible custom pipelines.
    pub fn key(self) -> PassTargetKey {
        self.key
    }

    /// Returns the mapping to use for layout, paint extraction and pointer routing.
    pub fn mapping(self) -> SurfaceMapping {
        self.mapping
    }

    /// Returns the physical size to use for pass setup and layer prepasses.
    pub fn attachment_size(self) -> [u32; 2] {
        self.attachment_size
    }

    /// Builds a [`SurfaceEnvironment`] from this target's mapping and the supplied host
    /// preferences.
    pub fn surface_environment(self, preferences: &BevySurfacePreferences) -> SurfaceEnvironment {
        preferences.surface_environment(self.mapping)
    }

    /// Builds a [`SurfaceFrameInput`] carrying this target's mapping and the `font_scale`-scaled
    /// root font size from `preferences` so `rem` units reflect accessible text scaling.
    pub fn frame_input(
        self,
        root: NodeId,
        delta_seconds: f32,
        preferences: &BevySurfacePreferences,
    ) -> SurfaceFrameInput {
        let env = self.surface_environment(preferences);
        SurfaceFrameInput::new(root, env.viewport, self.mapping.scale(), delta_seconds)
            .with_mapping(self.mapping)
    }

    /// Publishes this target's [`SurfaceEnvironment`], reduced-motion preference, and system
    /// locale to `tree` and `store` for the presenting `root` before flushing or stepping.
    ///
    /// System locale is `DataStore`-scoped (shared by roots on the same store when no custom
    /// `Localizer` is installed). Passing `None` or a whitespace-only string clears any prior
    /// system locale override back to `"und"` / left-to-right.
    pub fn publish_environment(
        self,
        tree: &mut UiTree,
        store: &mut DataStore,
        root: NodeId,
        preferences: &BevySurfacePreferences,
    ) {
        let env = self.surface_environment(preferences);
        tree.set_reduced_motion(preferences.reduced_motion.unwrap_or(false));
        store.set_surface_environment(tree, root, env);
        let locale = preferences
            .locale
            .as_deref()
            .map(str::trim)
            .filter(|tag| !tag.is_empty());
        store.set_system_locale(locale, document_direction(locale));
    }

    /// Borrows the caller's active pass. Use one wrapper for all Fret draws in the pass.
    /// The hardware viewport should cover the attachment because mapped paint carries the
    /// content offset and clip. Describe any already-set scissor with `with_scissor`.
    pub fn wrap_pass<'pass, 'encoder>(
        self,
        pass: &'pass mut wgpu::RenderPass<'encoder>,
    ) -> UiRenderPass<'pass, 'encoder> {
        UiRenderPass::new(pass, self.attachment_size)
    }
}

/// A renderer and queue shared by the Fret views of one Bevy render device.
#[derive(Debug)]
pub struct FretBevyBridge {
    renderer: WgpuUiRenderer,
    queue: wgpu::Queue,
}

impl FretBevyBridge {
    /// Uses the caller's existing device and queue. Pass the adapter that created the device.
    pub fn new(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        adapter: &wgpu::Adapter,
    ) -> Result<Self, RenderError> {
        Ok(Self {
            renderer: WgpuUiRenderer::new(device, adapter)?,
            queue: queue.clone(),
        })
    }

    /// Gives access to shared capabilities, the layer prepass and custom recording paths.
    pub fn renderer(&self) -> &WgpuUiRenderer {
        &self.renderer
    }

    /// Gives access to shared texture and material registration and renderer settings.
    pub fn renderer_mut(&mut self) -> &mut WgpuUiRenderer {
        &mut self.renderer
    }

    /// Allocates reusable state for one independently prepared view.
    pub fn create_pass_state(&self) -> UiPassState {
        self.renderer.create_pass_state()
    }

    /// Builds a target from the active color view and its camera geometry.
    ///
    /// Supply the actual attachment view format and optional depth/stencil state in `key`.
    /// The color format must share the texture's base format, including linear/sRGB pairs.
    /// The sample count comes from `color_view`, which is the color attachment's `view`
    /// field. The caller owns the resolve target, load/store ops and pass descriptor.
    pub fn view_target(
        &self,
        color_view: &wgpu::TextureView,
        key: PassTargetKey,
        viewport: BevyViewport,
    ) -> Result<BevyViewTarget, RenderError> {
        let attachment_size = viewport.attachment_size;
        let [width, height] = attachment_size;
        let texture = color_view.texture();
        if !(1..=texture.width()).contains(&width) || !(1..=texture.height()).contains(&height) {
            return Err(RenderError::InvalidAttachmentExtent);
        }
        validate_color_format(key.color_format(), texture.format())?;
        let mapping = viewport.mapping();
        if !mapping
            .logical_size()
            .into_iter()
            .all(|size| size.is_finite() && size > 0.0)
        {
            return Err(RenderError::InvalidSurface);
        }
        let key = key.with_sample_count(texture.sample_count(), &self.renderer)?;
        Ok(BevyViewTarget {
            key,
            mapping,
            attachment_size,
        })
    }

    /// Prepares screen-space draws and applies this view's HDR calibration on success.
    /// Extract the list using the target mapping and supply the matching font resolver.
    /// Submit all previous draws from this state before preparing it again.
    pub fn prepare(
        &mut self,
        state: &mut UiPassState,
        draw_list: &DrawList,
        target: BevyViewTarget,
        fonts: &impl FontResolver,
    ) -> Result<FrameStats, RenderError> {
        self.prepare_with_config(
            state,
            draw_list,
            target,
            PrepareConfig::new().with_fonts(fonts),
        )
    }

    /// Prepares screen-space draws with caller-supplied [`PrepareConfig`] (for example
    /// [`fret_render::TextRenderMode::PixelCrisp`], scroll offsets, animation time, or
    /// glyph run paint overrides) and applies this view's HDR calibration on success.
    ///
    /// Enforces `target.attachment_size()` as the physical attachment extent so fractional
    /// scales never round past the backing texture dimensions.
    pub fn prepare_with_config(
        &mut self,
        state: &mut UiPassState,
        draw_list: &DrawList,
        target: BevyViewTarget,
        config: PrepareConfig<'_>,
    ) -> Result<FrameStats, RenderError> {
        let stats = self.renderer.prepare_with(
            state,
            &self.queue,
            draw_list,
            target.key,
            target.mapping.render_surface(),
            config.with_attachment_extent(target.attachment_size),
        )?;
        state.set_surface_calibration(target.mapping);
        Ok(stats)
    }

    /// Prepares a [`UiSurface::WorldSpace3D`] panel for this view target and applies the view's
    /// HDR calibration on success.
    ///
    /// Returns [`RenderError::InvalidSurface`] if `surface` is not [`UiSurface::WorldSpace3D`].
    pub fn prepare_world(
        &mut self,
        state: &mut UiPassState,
        draw_list: &DrawList,
        target: BevyViewTarget,
        surface: UiSurface,
        fonts: &impl FontResolver,
    ) -> Result<FrameStats, RenderError> {
        self.prepare_world_with_config(
            state,
            draw_list,
            target,
            surface,
            PrepareConfig::new().with_fonts(fonts),
        )
    }

    /// Prepares a [`UiSurface::WorldSpace3D`] panel with caller-supplied [`PrepareConfig`] and
    /// applies the view's HDR calibration on success.
    ///
    /// Returns [`RenderError::InvalidSurface`] if `surface` is not [`UiSurface::WorldSpace3D`].
    pub fn prepare_world_with_config(
        &mut self,
        state: &mut UiPassState,
        draw_list: &DrawList,
        target: BevyViewTarget,
        surface: UiSurface,
        config: PrepareConfig<'_>,
    ) -> Result<FrameStats, RenderError> {
        if !matches!(surface, UiSurface::WorldSpace3D { .. }) {
            return Err(RenderError::InvalidSurface);
        }
        let stats = self.renderer.prepare_with(
            state,
            &self.queue,
            draw_list,
            target.key,
            surface,
            config,
        )?;
        state.set_surface_calibration(target.mapping);
        Ok(stats)
    }

    /// Records prepared screen-space draws into the caller's pass. The caller submits its encoder.
    pub fn record(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, '_>,
    ) -> Result<(), RenderError> {
        self.renderer
            .render_screen_with_debug_group(state, pass, debug_labels::GROUP_BEVY_UI_PASS)
    }

    /// Records prepared [`UiSurface::WorldSpace3D`] draws into the caller's pass using the camera
    /// view-projection matrix (`projection * view`, column-major).
    ///
    /// Returns [`RenderError::InvalidSurface`] if `view_projection` contains any non-finite
    /// entry or if `state` was prepared for a screen/offscreen surface instead of
    /// [`UiSurface::WorldSpace3D`].
    pub fn record_world(
        &self,
        state: &UiPassState,
        pass: &mut UiRenderPass<'_, '_>,
        view_projection: [[f32; 4]; 4],
    ) -> Result<(), RenderError> {
        if !view_projection
            .iter()
            .flatten()
            .all(|value| value.is_finite())
        {
            return Err(RenderError::InvalidSurface);
        }
        if state.prepared_world_space() == Some(false) {
            return Err(RenderError::InvalidSurface);
        }
        self.renderer
            .render_with_projection(state, pass, view_projection)
    }
}

fn validate_color_format(
    color: wgpu::TextureFormat,
    texture: wgpu::TextureFormat,
) -> Result<(), RenderError> {
    if color.remove_srgb_suffix() != texture.remove_srgb_suffix() {
        return Err(RenderError::UnsupportedColorFormat(color));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fret_core::{NodeKind, NodeStyle};
    use fret_data::UiValue;
    use wgpu::TextureFormat::{Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb, Rgba16Float};

    #[test]
    fn attachment_format_allows_srgb_views_of_the_same_base_format() {
        assert!(validate_color_format(Rgba8UnormSrgb, Rgba8Unorm).is_ok());
        assert!(validate_color_format(Rgba8Unorm, Rgba8UnormSrgb).is_ok());
        assert!(validate_color_format(Rgba16Float, Rgba16Float).is_ok());
        assert!(matches!(
            validate_color_format(Rgba16Float, Rgba8UnormSrgb),
            Err(RenderError::UnsupportedColorFormat(Rgba16Float))
        ));
        assert!(matches!(
            validate_color_format(Bgra8UnormSrgb, Rgba8UnormSrgb),
            Err(RenderError::UnsupportedColorFormat(Bgra8UnormSrgb))
        ));
    }

    #[test]
    fn camera_viewport_maps_input_and_rendering_with_the_same_calibration() {
        let mut viewport = BevyViewport::new([160, 100], 2.0);
        viewport.content = Rect::new(20.0, 10.0, 120.0, 80.0);
        viewport.dpi = 1.5;
        viewport.safe_insets = [24.0, 24.0, 16.0, 12.0];
        viewport.sdr_white_scale = 2.0;
        viewport.hdr_headroom = 4.0;

        let mapping = viewport.mapping();
        assert_eq!(mapping.logical_size(), [60.0, 40.0]);
        assert_eq!(mapping.dpi(), 1.5);
        assert_eq!(mapping.logical_safe_insets(), [2.0, 2.0, 3.0, 1.0]);
        assert_eq!(mapping.hit_point([40.0, 22.0]), Some([10.0, 6.0]));
        assert_eq!(mapping.hit_point([140.0, 22.0]), None);
        assert_eq!(mapping.physical_point([10.0, 6.0]), [40.0, 22.0]);
        assert_eq!(mapping.render_surface().logical_size(), (80.0, 50.0));
        assert_eq!(
            (mapping.sdr_white_scale(), mapping.hdr_headroom()),
            (2.0, 4.0)
        );
    }

    #[test]
    fn viewport_from_scale_policy_snaps_pixel_art_canvas_and_letterboxes() {
        let viewport = BevyViewport::from_scale_policy(
            [1300, 740],
            1.0,
            1.0,
            UiScalePolicy::ContainAspect {
                reference: [320.0, 180.0],
            },
            UiScaleSnap::Integer,
            [16.0, 16.0, 12.0, 12.0],
        );
        assert_eq!(viewport.scale, 4.0);
        assert_eq!(viewport.content, Rect::new(10.0, 10.0, 1280.0, 720.0));
        let mapping = viewport.mapping();
        assert_eq!(mapping.logical_size(), [320.0, 180.0]);
        assert_eq!(mapping.logical_safe_insets(), [1.5, 1.5, 0.5, 0.5]);
    }

    #[test]
    fn surface_preferences_forward_to_surface_environment_and_store() {
        let mut viewport = BevyViewport::new([640, 360], 2.0);
        viewport.safe_insets = [16.0, 16.0, 8.0, 12.0];
        viewport.sdr_white_scale = 2.0;
        viewport.hdr_headroom = 3.5;

        let prefs = BevySurfacePreferences::default().with(|p| {
            p.color_scheme = Some(ColorScheme::Dark);
            p.high_contrast = true;
            p.reduced_transparency = true;
            p.reduced_motion = Some(true);
            p.font_scale = 1.25;
            p.hud_scale = 1.5;
            p.keyboard_inset_bottom = 48.0;
            p.pointer_coarse = true;
            p.locale = Some("ar-EG".into());
        });

        let env = viewport.surface_environment(&prefs);
        assert_eq!(env.color_scheme, Some(ColorScheme::Dark));
        assert!(env.high_contrast);
        assert!(env.reduced_transparency);
        assert_eq!(env.reduced_motion, Some(true));
        assert_eq!(env.font_scale, 1.25);
        assert_eq!(env.hud_scale, 1.5);
        assert_eq!(env.keyboard_inset_bottom, 48.0);
        assert!(env.pointer_coarse);
        assert_eq!(env.sdr_white_scale, 2.0);
        assert_eq!(env.hdr_headroom, 3.5);
        assert_eq!(env.viewport.safe_area().left, 8.0);
        assert_eq!(env.viewport.safe_area().top, 4.0);
        assert_eq!(env.viewport.safe_area().bottom, 6.0);

        let mut tree = UiTree::new();
        let root = tree.spawn(NodeKind::Box, NodeStyle::default());
        let mut store = DataStore::new();
        let locale_tag = store.path("$locale.tag");
        let locale_dir = store.path("$locale.dir");
        let target = BevyViewTarget {
            key: PassTargetKey::new(Rgba8UnormSrgb),
            mapping: viewport.mapping(),
            attachment_size: viewport.attachment_size,
        };
        target.publish_environment(&mut tree, &mut store, root, &prefs);
        assert!(tree.reduced_motion());
        assert_eq!(store.surface_hud_scale(tree.id(), root), 1.5);
        let scheme_path = store
            .surface_environment_path(tree.id(), root, "$env.color-scheme")
            .unwrap();
        assert_eq!(store.get(scheme_path), Some(&UiValue::Str("dark".into())));
        let contrast_path = store
            .surface_environment_path(tree.id(), root, "$env.high-contrast")
            .unwrap();
        assert_eq!(store.get(contrast_path), Some(&UiValue::Bool(true)));
        assert_eq!(store.get(locale_tag), Some(&UiValue::Str("ar-EG".into())));
        assert_eq!(store.get(locale_dir), Some(&UiValue::Str("rtl".into())));

        // Preferences (including keyboard inset, pointer_coarse, sdr_white_scale, font_scale,
        // and reduced_motion) survive SurfaceFrame::step and subsequent idle frames.
        let mut text = fret_core::text::TextLayoutCache::new();
        let mut paint_cache = fret_core::paint::PaintCache::new();
        let mut draw_list = DrawList::new();
        let frame_input = target.frame_input(root, 1.0 / 60.0, &prefs);
        assert_eq!(
            frame_input.viewport.root_font_size(),
            env.viewport.root_font_size()
        );
        for _ in 0..2 {
            fret_data::frame::SurfaceFrame::new(
                &mut tree,
                &mut store,
                &mut text,
                &mut paint_cache,
                &mut draw_list,
            )
            .step(frame_input, [], |_| {})
            .unwrap();
        }
        let kb_path = store
            .surface_environment_path(tree.id(), root, "$env.keyboard-inset-bottom")
            .unwrap();
        let coarse_path = store
            .surface_environment_path(tree.id(), root, "$env.pointer-coarse")
            .unwrap();
        let sdr_path = store
            .surface_environment_path(tree.id(), root, "$env.sdr-white-scale")
            .unwrap();
        let font_scale_path = store
            .surface_environment_path(tree.id(), root, "$env.font-scale")
            .unwrap();
        assert_eq!(
            store.get(kb_path),
            Some(&UiValue::Length(fret_core::layout::Length::Px(48.0)))
        );
        assert_eq!(store.get(coarse_path), Some(&UiValue::Bool(true)));
        assert_eq!(store.get(sdr_path), Some(&UiValue::F64(2.0)));
        assert_eq!(store.get(font_scale_path), Some(&UiValue::F64(1.25)));
        assert!(tree.reduced_motion());

        // Clearing locale to None or whitespace resets system locale back to "und" / LTR.
        let cleared = prefs.clone().with(|p| {
            p.locale = None;
            p.reduced_motion = None;
        });
        target.publish_environment(&mut tree, &mut store, root, &cleared);
        assert_eq!(store.get(locale_tag), Some(&UiValue::Str("und".into())));
        assert_eq!(store.get(locale_dir), Some(&UiValue::Str("ltr".into())));
        assert!(!tree.reduced_motion());

        let blank = prefs.with(|p| p.locale = Some("   ".into()));
        target.publish_environment(&mut tree, &mut store, root, &blank);
        assert_eq!(store.get(locale_tag), Some(&UiValue::Str("und".into())));
        assert_eq!(store.get(locale_dir), Some(&UiValue::Str("ltr".into())));
    }
}
