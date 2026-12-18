use std::io::Cursor;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use fret_data::asset::AssetBytes;
use fret_data::atlas::{AtlasPage, AtlasRect};
use fret_devtools::RendererStatsSnapshot;
use fret_driver::surface::{DeviceErrorState, DeviceWakeSubscription};
use fret_host::hot_reload::FsAssetProvider;
use fret_render::{
    ColorTransfer, MaterialAdmissionPolicy, MaterialAdmissionReceipt, MaterialId,
    MaterialShaderDigest, TextureId, UiSurface,
};
use fret_wgpu::renderer::QUAD_SHADER_PRELUDE;
use fret_wgpu::{
    ExternalTextureDesc, FrameStats, PassTargetKey, TextureSamplerDesc, TextureTransaction,
    UiPassState, WgpuUiRenderer, upload_srgb_sprite,
};
use wgpu::naga;

use super::Result;
use super::hud::{Hud, SHADER, read_asset};

const MATERIAL_NAMES: [&str; 2] = ["@hud/cooldown", "@hud/cooldown-alt"];
const GLOW_NAME: &str = "HOT_GLOW";
const GLOW_SELECT: &str = "select(HOT_GLOW, fret_material_payload_vec4(item, 0u).yzw, fret_material_payload_vec4(item, 1u).x > 0.5)";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShaderChange {
    Parameters,
    Pipeline,
}

#[derive(Debug)]
pub(super) enum PreparedShader {
    Parameters([f32; 3]),
    Pipeline(AdmittedShader),
}

impl PreparedShader {
    pub fn change(&self) -> ShaderChange {
        match self {
            Self::Parameters(_) => ShaderChange::Parameters,
            Self::Pipeline(_) => ShaderChange::Pipeline,
        }
    }
}

#[derive(Debug)]
struct InstanceGlow {
    code: String,
    rgb: [f32; 3],
}

#[derive(Debug)]
pub(super) struct AdmittedShader {
    material: MaterialId,
    slot: usize,
    glow: Option<InstanceGlow>,
    source: String,
    receipt: MaterialAdmissionReceipt,
}

pub(super) struct DecodedPage {
    region: Vec<u8>,
    page: AtlasPage,
    bytes: AssetBytes,
    frame: AtlasRect,
}

pub(super) struct PreparedPage {
    texture: ExternalTextureDesc,
    page: AtlasPage,
    bytes: AssetBytes,
    frame: AtlasRect,
}

pub(super) struct PageTransaction<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    transaction: Option<TextureTransaction<'a>>,
    sprite_source: &'a mut Option<(NonZeroU32, AtlasPage, AssetBytes, AtlasRect)>,
    staged: Option<(NonZeroU32, AtlasPage, AssetBytes, AtlasRect)>,
}

impl PageTransaction<'_> {
    pub fn stage(&mut self, id: NonZeroU32, decoded: DecodedPage) -> Result<()> {
        let page = Gpu::upload_page_on(self.device, self.queue, decoded)?;
        self.stage_prepared(id, page)
    }

    pub fn stage_prepared(&mut self, id: NonZeroU32, page: PreparedPage) -> Result<()> {
        let transaction = self
            .transaction
            .as_mut()
            .ok_or("HUD texture transaction already finalized")?;
        transaction.stage(TextureId(id.get()), Some(page.texture))?;
        self.staged = Some((id, page.page, page.bytes, page.frame));
        Ok(())
    }

    pub fn rollback(&mut self) {
        self.staged = None;
        self.transaction.take();
    }

    pub fn commit(&mut self) -> Result<()> {
        if let Some(transaction) = self.transaction.take() {
            transaction.commit()?;
        }
        if let Some(source) = self.staged.take() {
            *self.sprite_source = Some(source);
        }
        Ok(())
    }
}

pub(super) struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub errors: Arc<DeviceErrorState>,
    wake: Option<DeviceWakeSubscription>,
    renderer: WgpuUiRenderer,
    pass: UiPassState,
    target: PassTargetKey,
    clear: wgpu::Color,
    shader: Option<AdmittedShader>,
    logical_material_generation: u64,
    active_material_digest: Option<MaterialShaderDigest>,
    rejected_shader: Option<MaterialAdmissionReceipt>,
    last_material_rejected: Option<(u64, String)>,
    sprite_source: Option<(NonZeroU32, AtlasPage, AssetBytes, AtlasRect)>,
}

pub(super) fn adapter(
    instance: &wgpu::Instance,
    surface: Option<&wgpu::Surface<'_>>,
) -> Result<wgpu::Adapter> {
    Ok(pollster::block_on(instance.request_adapter(
        &wgpu::RequestAdapterOptions {
            compatible_surface: surface,
            ..Default::default()
        },
    ))?)
}

impl Gpu {
    pub fn new(adapter: &wgpu::Adapter, color_format: wgpu::TextureFormat) -> Result<Self> {
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("fret.live_hud.device"),
                ..Default::default()
            }))?;
        let renderer = WgpuUiRenderer::new(&device, adapter)?;
        let mut pass = renderer.create_pass_state();
        let encoding = if color_format.is_srgb() {
            ColorTransfer::Linear
        } else {
            ColorTransfer::Srgb
        };
        pass.set_target_encoding(encoding);
        pass.set_glyph_display_transfer(ColorTransfer::Srgb);
        Ok(Self {
            device,
            queue,
            errors: Arc::default(),
            wake: None,
            renderer,
            pass,
            target: PassTargetKey::new(color_format),
            clear: clear_color(encoding),
            shader: None,
            logical_material_generation: 0,
            active_material_digest: None,
            rejected_shader: None,
            last_material_rejected: None,
            sprite_source: None,
        })
    }

    pub fn observe_loss(&mut self, wake: impl Fn() + Send + Sync + 'static) {
        self.errors.install(&self.device);
        self.wake = Some(self.errors.attach(Arc::new(move |_, message, lost| {
            eprintln!("HUD GPU error ({message})");
            if lost {
                wake();
            }
        })));
    }

    pub fn rebuild(&self, adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> Result<Self> {
        let mut gpu = Self::new(adapter, format)?;
        if let Some(current) = &self.shader {
            let candidate = gpu.prepare_shader_source(current.source.clone(), false)?;
            gpu.install_shader(candidate);
            if let Some(glow) = &current.glow {
                gpu.install_shader(PreparedShader::Parameters(glow.rgb));
            }
            gpu.logical_material_generation = self.logical_material_generation;
            gpu.active_material_digest = self.active_material_digest;
        }
        if let Some((id, page, bytes, frame)) = &self.sprite_source {
            let sprite = gpu.prepare_page(page.clone(), bytes.clone(), *frame)?;
            gpu.install_page(*id, sprite)?;
        }
        Ok(gpu)
    }

    pub fn shader_source(assets: &mut FsAssetProvider) -> Result<String> {
        let bytes = read_asset(assets, SHADER)?;
        Ok(std::str::from_utf8(bytes.as_ref())?.to_owned())
    }

    pub fn prepare_shader_source(
        &mut self,
        source: String,
        defer_publication: bool,
    ) -> Result<PreparedShader> {
        let defaults = MaterialAdmissionPolicy::default();
        let policy = defaults.tighten(
            defaults
                .with_max_source_bytes(16 * 1024)
                .with_max_extra_bind_groups(0)
                .with_max_payload_bytes(size_of::<[f32; 5]>())
                .with_max_statement_complexity(256),
        );
        let glow = (source.len() <= policy.max_source_bytes())
            .then(|| instance_glow(&format!("{QUAD_SHADER_PRELUDE}\n{source}")))
            .flatten();
        if let Some(glow) = &glow
            && self
                .shader
                .as_ref()
                .and_then(|shader| shader.glow.as_ref())
                .is_some_and(|old| old.code == glow.code)
        {
            return Ok(PreparedShader::Parameters(glow.rgb));
        }

        // A combined edit admits the candidate in the unused slot until the mount
        // and atlas publish. Standalone shader edits can update the live slot directly.
        let slot = self.shader.as_ref().map_or(0, |shader| {
            if defer_publication {
                1 - shader.slot
            } else {
                shader.slot
            }
        });
        match self.renderer.admit_custom_material_wgsl(
            MATERIAL_NAMES[slot],
            self.target,
            &source,
            &[],
            &policy,
        ) {
            Ok((material, receipt)) => Ok(PreparedShader::Pipeline(AdmittedShader {
                material,
                slot,
                glow,
                source,
                receipt,
            })),
            Err(receipt) => {
                let error = receipt.error().map_or_else(
                    || "HUD material admission failed".into(),
                    ToString::to_string,
                );
                let retained_generation = (self.logical_material_generation > 0)
                    .then_some(self.logical_material_generation);
                let normalized = receipt.error().cloned().map_or(receipt, |reason| {
                    MaterialAdmissionReceipt::rejected(
                        MATERIAL_NAMES[0],
                        retained_generation,
                        None,
                        reason,
                    )
                });
                self.last_material_rejected =
                    Some((self.logical_material_generation, error.clone()));
                self.rejected_shader = Some(normalized);
                Err(error.into())
            }
        }
    }

    pub fn install_shader(&mut self, candidate: PreparedShader) -> (MaterialId, Option<[f32; 3]>) {
        match candidate {
            PreparedShader::Parameters(rgb) => {
                if let Some(glow) = self.shader.as_mut().and_then(|shader| shader.glow.as_mut()) {
                    glow.rgb = rgb;
                }
            }
            PreparedShader::Pipeline(shader) => {
                self.logical_material_generation += 1;
                self.active_material_digest = Some(shader.receipt.digest());
                self.shader = Some(shader);
            }
        }
        self.rejected_shader = None;
        self.last_material_rejected = None;
        self.active_material()
    }

    pub fn active_material(&self) -> (MaterialId, Option<[f32; 3]>) {
        self.shader
            .as_ref()
            .map_or((MaterialId(0), None), |shader| {
                (shader.material, shader.glow.as_ref().map(|glow| glow.rgb))
            })
    }

    pub fn material_receipt(&self) -> Option<&MaterialAdmissionReceipt> {
        self.rejected_shader
            .as_ref()
            .or_else(|| self.shader.as_ref().map(|shader| &shader.receipt))
    }

    pub fn last_material_rejected(&self) -> Option<(u64, &str)> {
        self.last_material_rejected
            .as_ref()
            .map(|(generation, error)| (*generation, error.as_str()))
    }

    pub fn last_known_good_material(&self) -> Option<(u64, MaterialShaderDigest)> {
        Some((
            self.logical_material_generation,
            self.active_material_digest?,
        ))
    }

    pub fn prepare_page(
        &self,
        page: AtlasPage,
        bytes: AssetBytes,
        frame: AtlasRect,
    ) -> Result<PreparedPage> {
        self.upload_page(Self::decode_page(
            page,
            bytes,
            frame,
            self.device.limits().max_texture_dimension_2d,
        )?)
    }

    pub fn decode_page(
        page: AtlasPage,
        bytes: AssetBytes,
        frame: AtlasRect,
        max: u32,
    ) -> Result<DecodedPage> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes.as_ref()));
        decoder.set_transformations(
            png::Transformations::normalize_to_color8() | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info()?;
        let [width, height] = page.size;
        if reader.info().size() != (width, height) || width > max || height > max {
            return Err(format!(
                "{} dimensions must match the atlas page and fit the device",
                page.image
            )
            .into());
        }
        let capacity = reader
            .output_buffer_size()
            .ok_or("atlas pixel buffer is too large")?;
        let mut pixels = vec![0; capacity];
        let info = reader.next_frame(&mut pixels)?;
        if info.color_type != png::ColorType::Rgba || (info.width, info.height) != (width, height) {
            return Err(format!(
                "{} must contain a full-size RGB or RGBA PNG frame",
                page.image
            )
            .into());
        }
        // Background-image sampling addresses the entire registered image.
        let stride = width as usize * 4;
        let start = frame.x as usize * 4;
        let end = start + frame.width as usize * 4;
        let region: Vec<_> = pixels
            .chunks_exact(stride)
            .skip(frame.y as usize)
            .take(frame.height as usize)
            .flat_map(|row| &row[start..end])
            .copied()
            .collect();
        Ok(DecodedPage {
            region,
            page,
            bytes,
            frame,
        })
    }

    pub fn upload_page(&self, decoded: DecodedPage) -> Result<PreparedPage> {
        Self::upload_page_on(&self.device, &self.queue, decoded)
    }

    fn upload_page_on(
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        decoded: DecodedPage,
    ) -> Result<PreparedPage> {
        let DecodedPage {
            region,
            page,
            bytes,
            frame,
        } = decoded;
        let texture = upload_srgb_sprite(
            device,
            queue,
            Some("fret.live_hud.panel_atlas"),
            [frame.width, frame.height],
            &[&region],
            TextureSamplerDesc::LINEAR,
        )?;
        Ok(PreparedPage {
            texture,
            page,
            bytes,
            frame,
        })
    }

    pub fn with_page_transaction<T>(
        &mut self,
        run: impl FnOnce(&mut PageTransaction<'_>) -> Result<T>,
    ) -> Result<T> {
        let mut page_tx = PageTransaction {
            device: &self.device,
            queue: &self.queue,
            transaction: Some(self.renderer.texture_transaction()),
            sprite_source: &mut self.sprite_source,
            staged: None,
        };
        run(&mut page_tx)
    }

    pub fn install_page(&mut self, id: NonZeroU32, page: PreparedPage) -> Result<()> {
        self.patch_page(id, page, || Ok(()))
    }

    pub fn patch_page(
        &mut self,
        id: NonZeroU32,
        page: PreparedPage,
        patch: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let mut transaction = self.renderer.texture_transaction();
        transaction.stage(TextureId(id.get()), Some(page.texture))?;
        patch()?;
        transaction.commit()?;
        self.sprite_source = Some((id, page.page, page.bytes, page.frame));
        Ok(())
    }

    pub fn draw(
        &mut self,
        hud: &mut Hud,
        view: &wgpu::TextureView,
        surface: UiSurface,
        now: Instant,
    ) -> Result<FrameStats> {
        hud.extract(surface, now)?;
        if hud
            .inspector()
            .is_some_and(fret_devtools::DevTools::wants_batch_trace)
        {
            let (_, trace) = self.renderer.prepare_with_trace(
                &mut self.pass,
                &self.queue,
                &hud.list,
                self.target,
                surface,
                &hud.text,
            )?;
            hud.set_batch_trace(trace);
        } else {
            self.renderer.prepare_with_resolver(
                &mut self.pass,
                &self.queue,
                &hud.list,
                self.target,
                surface,
                &hud.text,
            )?;
        }
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("fret.live_hud.frame"),
            });
        let size = [view.texture().width(), view.texture().height()];
        self.renderer.prepare_layers(
            &mut self.pass,
            &mut encoder,
            size,
            fret_wgpu::BackdropSource::Clear(self.clear),
        )?;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("fret.live_hud.ui_pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(self.clear),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            self.renderer.render_screen(
                &self.pass,
                &mut fret_wgpu::UiRenderPass::new(&mut pass, size),
            )?;
        }
        self.queue.submit([encoder.finish()]);
        let stats = self.pass.last_stats();
        if hud.inspector().is_some() {
            hud.set_renderer_stats(renderer_stats_snapshot(stats));
        }
        Ok(stats)
    }
}

fn renderer_stats_snapshot(stats: FrameStats) -> RendererStatsSnapshot {
    use fret_wgpu::BatchBreakReason;

    RendererStatsSnapshot::default().with(|snapshot| {
        snapshot.instances = [
            stats.quad_instances,
            stats.glyph_instances,
            stats.sprite_instances,
            stats.external_textures,
            stats.custom_materials,
        ]
        .into_iter()
        .map(u64::from)
        .sum();
        snapshot.batch_breaks = [
            BatchBreakReason::PipelineKind,
            BatchBreakReason::TextureOrAtlasPage,
            BatchBreakReason::OverlapOrder,
            BatchBreakReason::TransformChange,
            BatchBreakReason::Barrier,
            BatchBreakReason::HardwareScissor,
        ]
        .into_iter()
        .map(|reason| u64::from(stats.batch_breaks.count(reason)))
        .sum();
        snapshot.draw_calls = stats.draw_calls;
        snapshot.viewport_pixels = stats.viewport_pixels;
        snapshot.estimated_shaded_pixels = stats.estimated_shaded_pixels;
        snapshot.estimated_overdraw_thousandths = stats.estimated_overdraw_thousandths;
        snapshot.pass_pixel_traffic = stats.pass_pixel_traffic;
        snapshot.glyph_atlas_pages = stats.atlas_pages;
        snapshot.glyph_atlas_bytes = stats.atlas_bytes;
        snapshot.peak_offscreen_attachment_bytes = stats.peak_offscreen_attachment_bytes;
        snapshot.layer_attachment_bytes = stats.layer_attachment_bytes;
        snapshot.backdrop_attachment_bytes = stats.backdrop_attachment_bytes;
        snapshot.peak_vram_estimate_bytes = stats.peak_vram_estimate_bytes;
        snapshot.backdrop_copy_bytes = stats.backdrop_copy_bytes;
        snapshot.deferred_glyph_rasters = stats.deferred_glyph_rasters;
        snapshot.glyph_evictions = stats.glyph_evictions;
        snapshot.reclaimed_atlas_tiles = stats.reclaimed_tiles;
        snapshot.custom_materials = stats.custom_materials;
    })
}

fn clear_color(encoding: ColorTransfer) -> wgpu::Color {
    let mut rgb = [0.004_f64, 0.009, 0.017];
    if encoding == ColorTransfer::Srgb {
        rgb = rgb.map(|value| 1.055 * value.powf(1.0 / 2.4) - 0.055);
    }
    let [r, g, b] = rgb;
    wgpu::Color { r, g, b, a: 1.0 }
}

#[cfg(test)]
#[test]
fn software_srgb_clear_matches_the_hardware_srgb_display_bytes() {
    let clear = clear_color(ColorTransfer::Srgb);
    assert_eq!(
        [clear.r, clear.g, clear.b].map(|channel| (channel * 255.0).round() as u8),
        [13, 24, 35]
    );
    let clear = clear_color(ColorTransfer::Linear);
    assert_eq!([clear.r, clear.g, clear.b], [0.004, 0.009, 0.017]);
}

#[cfg(test)]
#[test]
fn logical_material_generation_stays_monotonic_across_slots_and_rejections() -> Result<()> {
    let mut options = wgpu::InstanceDescriptor::new_without_display_handle();
    options.backends = wgpu::Backends::NOOP;
    options.backend_options.noop = wgpu::NoopBackendOptions::enabled();
    let instance = wgpu::Instance::new(options);
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))?;
    let mut gpu = Gpu::new(&adapter, wgpu::TextureFormat::Rgba8UnormSrgb)?;
    assert_eq!(gpu.last_known_good_material(), None);
    assert_eq!(gpu.last_material_rejected(), None);

    let source = std::fs::read_to_string(super::examples_dir().join(SHADER))?;
    let body_v2 = source.replace("glow_rgb, charged", "glow_rgb.bgr, charged");
    let body_v3 = source.replace("glow_rgb, charged", "glow_rgb.gbr, charged");
    let body_v4 = source.replace("glow_rgb, charged", "glow_rgb.rbg, charged");

    // Initial admission activates slot 0 -> logical generation 1.
    let initial = gpu.prepare_shader_source(source, false)?;
    gpu.install_shader(initial);
    let (gen1, digest1) = gpu.last_known_good_material().ok_or("missing gen 1")?;
    assert_eq!(gen1, 1);

    // Standalone body edit updates slot 0 -> logical generation 2.
    let standalone = gpu.prepare_shader_source(body_v2, false)?;
    gpu.install_shader(standalone);
    let (gen2, digest2) = gpu.last_known_good_material().ok_or("missing gen 2")?;
    assert_eq!(gen2, 2);
    assert_ne!(digest2, digest1);

    // Combined edit activates standby slot 1 -> logical generation must advance to 3
    // rather than regressing to slot 1's renderer generation (1).
    let combined = gpu.prepare_shader_source(body_v3, true)?;
    gpu.install_shader(combined);
    let (gen3, digest3) = gpu.last_known_good_material().ok_or("missing gen 3")?;
    assert_eq!(gen3, 3);
    assert_ne!(digest3, digest2);

    // Rejecting a combined edit on standby slot 0 (whose renderer generation is 2) must
    // preserve active logical generation 3 and report 3 as the retained generation.
    assert!(
        gpu.prepare_shader_source("fn invalid_shader(".into(), true)
            .is_err()
    );
    assert_eq!(gpu.last_known_good_material(), Some((3, digest3)));
    assert!(matches!(gpu.last_material_rejected(), Some((3, _))));
    assert_eq!(
        gpu.material_receipt()
            .and_then(MaterialAdmissionReceipt::retained_previous_generation),
        Some(3)
    );

    // Preparing a valid combined edit without installing it must not advance logical generation.
    let _aborted = gpu.prepare_shader_source(body_v4.clone(), true)?;
    assert_eq!(gpu.last_known_good_material(), Some((3, digest3)));

    // Installing the combined edit on slot 0 advances monotonically to 4 and clears rejection.
    let recovered = gpu.prepare_shader_source(body_v4, true)?;
    gpu.install_shader(recovered);
    let (gen4, digest4) = gpu.last_known_good_material().ok_or("missing gen 4")?;
    assert_eq!(gen4, 4);
    assert_ne!(digest4, digest3);
    assert_eq!(gpu.last_material_rejected(), None);
    Ok(())
}

fn instance_glow(source: &str) -> Option<InstanceGlow> {
    use naga::valid::{Capabilities, ValidationFlags, Validator};
    use naga::{Expression, Literal, Scalar, TypeInner, VectorSize};

    // The constant must appear only in its declaration and the opt-in expression.
    if !source.contains(GLOW_SELECT) || source.matches(GLOW_NAME).count() != 2 {
        return None;
    }
    let module = naga::front::wgsl::parse_str(source).ok()?;
    let (handle, constant) = module
        .constants
        .iter()
        .find(|(_, c)| c.name.as_deref() == Some(GLOW_NAME))?;
    if !matches!(
        module.types[constant.ty].inner,
        TypeInner::Vector {
            size: VectorSize::Tri,
            scalar: Scalar::F32
        }
    ) {
        return None;
    }
    let components = match &module.global_expressions[constant.init] {
        Expression::Compose { components, .. } => components.as_slice().try_into().ok()?,
        Expression::Splat { value, .. } => [*value; 3],
        _ => return None,
    };
    let [Some(r), Some(g), Some(b)] =
        components.map(|component| match module.global_expressions[component] {
            Expression::Literal(Literal::F32(value)) if value.is_finite() => Some(value),
            _ => None,
        })
    else {
        return None;
    };

    Validator::new(ValidationFlags::all(), Capabilities::default())
        .validate(&module)
        .ok()?;
    let declaration = module.constants.get_span(handle).to_range()?;
    let mut code = source.to_owned();
    code.replace_range(declaration, "");
    Some(InstanceGlow {
        code,
        rgb: [r, g, b],
    })
}
