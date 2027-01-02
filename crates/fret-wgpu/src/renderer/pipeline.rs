//! Built-in pipeline creation and layer blend states.

use super::prepare::StartupObserver;
use super::{
    PassTargetKey, RenderError, WgpuUiRenderer,
    indexed_paint::{IndexedPaint, PaintLayout},
    presentation::SrgbBlit,
    primitive_shader::{GRADIENT, IMAGE, LINEAR_GRADIENT, PRIMITIVE_SHADER_PRELUDE, RASTER_TILE},
};
use crate::debug_labels;

#[cfg(not(target_arch = "wasm32"))]
mod workers;
use fret_render::glyph::{GLYPH_MATH_WGSL, glyph_mask_wgsl};
use fret_render::{BlendMode, FRAME_SHADER_PRELUDE};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct UsedPipelines(u32);

impl UsedPipelines {
    pub(super) const SIMPLE_QUAD: u32 = 1 << 0;
    pub(super) const QUAD: u32 = 1 << 1;
    pub(super) const INDEXED_GRADIENT: u32 = 1 << 2;
    pub(super) const SPRITE: u32 = 1 << 3;
    pub(super) const BG_IMAGE: u32 = 1 << 4;
    pub(super) const GLYPH: u32 = 1 << 5;
    pub(super) const DISTANCE_GLYPH: u32 = 1 << 6;
    pub(super) const EXTERNAL: u32 = 1 << 7;
    pub(super) const ROUNDED_QUAD: u32 = 1 << 8;
    pub(super) const SIMPLE_GLYPH: u32 = 1 << 9;
    pub(super) const SHADOW_QUAD: u32 = 1 << 10;
    pub(super) const DECORATED_QUAD: u32 = 1 << 11;
    pub(super) const SIMPLE_EXTERNAL: u32 = 1 << 12;
    pub(super) const DECORATED_FLAT: u32 = 1 << 13;
    pub(super) const SIMPLE_QUAD_CLIPPED: u32 = 1 << 14;
    pub(super) const SIMPLE_GLYPH_CLIPPED: u32 = 1 << 15;
    /// Internal lattice marker: a quad batch uses a non-simple clip or elliptical border.
    pub(super) const COMPLEX_QUAD_SHAPE: u32 = 1 << 16;
    #[cfg(test)]
    const ALL: Self = Self(Self::COMPLEX_QUAD_SHAPE - 1);

    pub(super) fn mark(&mut self, bit: u32) {
        self.0 |= bit;
    }

    pub(super) fn has(self, bit: u32) -> bool {
        self.0 & bit != 0
    }

    pub(super) fn merged(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(super) fn selected(mut self) -> Self {
        let complex_quad_shape = self.has(Self::COMPLEX_QUAD_SHAPE);
        self.0 &= !Self::COMPLEX_QUAD_SHAPE;
        // The indexed entry has the extra paint binding and can also read solid fills.
        if self.has(Self::INDEXED_GRADIENT) {
            self.0 &= !(Self::QUAD
                | Self::DECORATED_QUAD
                | Self::DECORATED_FLAT
                | Self::SHADOW_QUAD
                | Self::ROUNDED_QUAD);
        } else if self.has(Self::QUAD) {
            self.0 &= !(Self::DECORATED_QUAD
                | Self::DECORATED_FLAT
                | Self::SHADOW_QUAD
                | Self::ROUNDED_QUAD);
        } else if self.has(Self::DECORATED_QUAD)
            || (self.has(Self::DECORATED_FLAT)
                && (self.has(Self::SHADOW_QUAD) || complex_quad_shape))
        {
            self.0 |= Self::DECORATED_QUAD;
            self.0 &= !(Self::DECORATED_FLAT | Self::SHADOW_QUAD | Self::ROUNDED_QUAD);
        } else if self.has(Self::SHADOW_QUAD) || self.has(Self::DECORATED_FLAT) {
            self.0 &= !Self::ROUNDED_QUAD;
        }
        if self.has(Self::SIMPLE_QUAD_CLIPPED) {
            self.0 &= !Self::SIMPLE_QUAD;
        }
        if self.has(Self::GLYPH) {
            self.0 &= !(Self::SIMPLE_GLYPH | Self::SIMPLE_GLYPH_CLIPPED);
        } else if self.has(Self::SIMPLE_GLYPH_CLIPPED) {
            self.0 &= !Self::SIMPLE_GLYPH;
        }
        self
    }
}

#[derive(Debug, Default)]
pub(super) struct PipelineSet {
    pub(super) decorated_quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) decorated_flat: OnceLock<wgpu::RenderPipeline>,
    pub(super) shadow_quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) rounded_quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) simple_glyph: OnceLock<wgpu::RenderPipeline>,
    pub(super) simple_glyph_clipped: OnceLock<wgpu::RenderPipeline>,
    pub(super) simple_quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) simple_quad_clipped: OnceLock<wgpu::RenderPipeline>,
    pub(super) quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) sprite: OnceLock<wgpu::RenderPipeline>,
    pub(super) glyph: OnceLock<wgpu::RenderPipeline>,
    pub(super) distance_glyph: OnceLock<wgpu::RenderPipeline>,
    pub(super) external: OnceLock<wgpu::RenderPipeline>,
    pub(super) simple_external: OnceLock<wgpu::RenderPipeline>,
    pub(super) paint: [OnceLock<wgpu::RenderPipeline>; 2],
}

struct PipelineSlot<'a> {
    bit: u32,
    slot: &'a mut OnceLock<wgpu::RenderPipeline>,
    shader_index: usize,
    vertex_entry: &'static str,
    fragment_entry: &'static str,
    label: &'static str,
}

impl PipelineSet {
    fn slots(&mut self) -> [PipelineSlot<'_>; 16] {
        use BuiltinShaders as S;
        use UsedPipelines as P;
        let [gradient, image] = &mut self.paint;
        let slot = |bit, slot, shader_index, vertex_entry, fragment_entry, label| PipelineSlot {
            bit,
            slot,
            shader_index,
            vertex_entry,
            fragment_entry,
            label,
        };
        [
            // Cold jobs retain this order, with the costliest build on the caller.
            slot(
                P::QUAD,
                &mut self.quad,
                S::QUAD,
                "vs_scroll",
                "fs_main",
                debug_labels::PIPELINE_QUAD,
            ),
            slot(
                P::INDEXED_GRADIENT,
                gradient,
                S::QUAD,
                "vs_scroll",
                "fs_gradient",
                debug_labels::PIPELINE_INDEXED_GRADIENT,
            ),
            slot(
                P::EXTERNAL,
                &mut self.external,
                S::EXTERNAL,
                "vs_main",
                "fs_main",
                debug_labels::PIPELINE_EXTERNAL,
            ),
            slot(
                P::DECORATED_QUAD,
                &mut self.decorated_quad,
                S::QUAD,
                "vs_main",
                "fs_decorated_basic",
                debug_labels::PIPELINE_DECORATED_QUAD,
            ),
            slot(
                P::SHADOW_QUAD,
                &mut self.shadow_quad,
                S::QUAD,
                "vs_main",
                "fs_shadow",
                debug_labels::PIPELINE_SHADOW_QUAD,
            ),
            slot(
                P::DECORATED_FLAT,
                &mut self.decorated_flat,
                S::QUAD,
                "vs_main",
                "fs_decorated_flat",
                debug_labels::PIPELINE_DECORATED_FLAT,
            ),
            slot(
                P::ROUNDED_QUAD,
                &mut self.rounded_quad,
                S::QUAD,
                "vs_main",
                "fs_rounded",
                debug_labels::PIPELINE_ROUNDED_QUAD,
            ),
            slot(
                P::GLYPH,
                &mut self.glyph,
                S::GLYPH,
                "vs_main",
                "fs_main",
                debug_labels::PIPELINE_GLYPH,
            ),
            slot(
                P::DISTANCE_GLYPH,
                &mut self.distance_glyph,
                S::DISTANCE_GLYPH,
                "vs_main",
                "fs_distance",
                debug_labels::PIPELINE_DISTANCE_GLYPH,
            ),
            slot(
                P::SPRITE,
                &mut self.sprite,
                S::SPRITE,
                "vs_main",
                "fs_main",
                debug_labels::PIPELINE_SPRITE,
            ),
            slot(
                P::BG_IMAGE,
                image,
                S::SPRITE,
                "vs_main",
                "fs_bg_image",
                debug_labels::PIPELINE_INDEXED_IMAGE,
            ),
            slot(
                P::SIMPLE_EXTERNAL,
                &mut self.simple_external,
                S::EXTERNAL,
                "vs_main",
                "fs_external_simple",
                debug_labels::PIPELINE_SIMPLE_EXTERNAL,
            ),
            slot(
                P::SIMPLE_QUAD_CLIPPED,
                &mut self.simple_quad_clipped,
                S::QUAD,
                "vs_main",
                "fs_simple_clipped",
                debug_labels::PIPELINE_SIMPLE_QUAD_CLIPPED,
            ),
            slot(
                P::SIMPLE_GLYPH_CLIPPED,
                &mut self.simple_glyph_clipped,
                S::SIMPLE_GLYPH,
                "vs_main",
                "fs_simple_clipped",
                debug_labels::PIPELINE_SIMPLE_GLYPH_CLIPPED,
            ),
            slot(
                P::SIMPLE_QUAD,
                &mut self.simple_quad,
                S::QUAD,
                "vs_main",
                "fs_simple",
                debug_labels::PIPELINE_SIMPLE_QUAD,
            ),
            slot(
                P::SIMPLE_GLYPH,
                &mut self.simple_glyph,
                S::SIMPLE_GLYPH,
                "vs_main",
                "fs_simple",
                debug_labels::PIPELINE_SIMPLE_GLYPH,
            ),
        ]
    }

    pub(super) fn ensure_used(
        renderer: &mut WgpuUiRenderer,
        target: PassTargetKey,
        used: UsedPipelines,
        startup: Option<StartupObserver<'_>>,
    ) -> Result<(), super::RenderError> {
        let observer = startup.map(StartupObserver::get);
        let set = renderer.pipelines.entry(target).or_default();
        let missing = set.slots().map(|entry| {
            (used.has(entry.bit) && entry.slot.get().is_none()).then_some((
                entry.bit,
                entry.shader_index,
                entry.vertex_entry,
                entry.fragment_entry,
                entry.label,
            ))
        });
        if missing.iter().all(Option::is_none) {
            return Ok(());
        }
        // Resolve all shared modules and layouts on the caller before borrowing the slots.
        let shaders = &renderer.shaders;
        let specs = missing.map(|job| {
            let (bit, index, vertex_entry, fragment_entry, label) = job?;
            let (module, layout) = shaders.shader(renderer, index, observer);
            let layout = match bit {
                UsedPipelines::INDEXED_GRADIENT => {
                    &shaders
                        .paint_layout(renderer, IndexedPaint::Gradient)
                        .pipeline
                }
                UsedPipelines::BG_IMAGE => {
                    &shaders
                        .paint_layout(renderer, IndexedPaint::BgImage)
                        .pipeline
                }
                _ => layout,
            };
            Some(BuiltinPipeline {
                label,
                layout: layout.clone(),
                module: module.clone(),
                target,
                vertex_entry,
                fragment_entry,
            })
        });
        let device = &renderer.device;
        let cache = renderer
            .pipeline_cache
            .as_ref()
            .map(super::RendererPipelineCache::as_wgpu);
        let slots = renderer.pipelines.get_mut(&target).unwrap().slots();
        let mut jobs = Vec::with_capacity(missing.iter().flatten().count());
        for (entry, spec) in slots.into_iter().zip(specs) {
            if let Some(spec) = spec {
                jobs.push((&*entry.slot, spec));
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        workers::compile(&jobs, device, cache, startup, workers::worker)?;
        #[cfg(target_arch = "wasm32")]
        for (slot, pipeline) in jobs {
            slot.get_or_init(|| pipeline.spec().build(device, cache, observer));
        }
        Ok(())
    }

    pub(super) fn simple_quad(&self, used: UsedPipelines) -> &wgpu::RenderPipeline {
        if used.has(UsedPipelines::SIMPLE_QUAD_CLIPPED) {
            return self
                .simple_quad_clipped
                .get()
                .expect("clipped simple quad pipeline prepared");
        }
        self.simple_quad
            .get()
            .expect("simple quad pipeline prepared")
    }

    pub(super) fn quad(&self, used: UsedPipelines) -> &wgpu::RenderPipeline {
        if used.has(UsedPipelines::ROUNDED_QUAD) {
            return self
                .rounded_quad
                .get()
                .expect("rounded quad pipeline prepared");
        }
        if used.has(UsedPipelines::DECORATED_FLAT) {
            return self
                .decorated_flat
                .get()
                .expect("flat decorated quad pipeline prepared");
        }
        if used.has(UsedPipelines::SHADOW_QUAD) {
            return self
                .shadow_quad
                .get()
                .expect("shadow quad pipeline prepared");
        }
        if used.has(UsedPipelines::DECORATED_QUAD) {
            return self
                .decorated_quad
                .get()
                .expect("decorated quad pipeline prepared");
        }
        self.quad.get().expect("quad pipeline prepared")
    }

    pub(super) fn glyph(&self, used: UsedPipelines) -> &wgpu::RenderPipeline {
        if used.has(UsedPipelines::SIMPLE_GLYPH) {
            return self
                .simple_glyph
                .get()
                .expect("simple glyph pipeline prepared");
        }
        if used.has(UsedPipelines::SIMPLE_GLYPH_CLIPPED) {
            return self
                .simple_glyph_clipped
                .get()
                .expect("clipped simple glyph pipeline prepared");
        }
        self.glyph.get().expect("glyph pipeline prepared")
    }

    pub(super) fn distance_glyph(&self) -> &wgpu::RenderPipeline {
        self.distance_glyph
            .get()
            .expect("distance glyph pipeline prepared")
    }

    pub(super) fn image(
        &self,
        renderer: &WgpuUiRenderer,
        target: PassTargetKey,
        simple: bool,
        sprite: bool,
    ) -> Result<&wgpu::RenderPipeline, RenderError> {
        if simple {
            return Ok(self
                .simple_external
                .get()
                .expect("simple image pipeline prepared"));
        }
        // A live sampler swap or calibration change can require the full shader
        // after prepare. Populate the same slot as the normal cold pipeline jobs.
        let (slot, index) = if sprite {
            (&self.sprite, BuiltinShaders::SPRITE)
        } else {
            (&self.external, BuiltinShaders::EXTERNAL)
        };
        if let Some(pipeline) = slot.get() {
            return Ok(pipeline);
        }
        let (module, layout) = renderer.shaders.shader(renderer, index, None);
        let pipeline = BuiltinPipeline {
            label: BuiltinShaders::SOURCES[index].2,
            layout: layout.clone(),
            module: module.clone(),
            target,
            vertex_entry: "vs_main",
            fragment_entry: "fs_main",
        };
        #[cfg(not(target_arch = "wasm32"))]
        let valid =
            pipeline.checked_build(&renderer.device, renderer.raw_pipeline_cache(), None)?;
        #[cfg(target_arch = "wasm32")]
        let valid = pipeline
            .spec()
            .build(&renderer.device, renderer.raw_pipeline_cache(), None);
        Ok(slot.get_or_init(|| valid))
    }

    pub(super) fn paint(&self, kind: IndexedPaint) -> &wgpu::RenderPipeline {
        self.paint[kind as usize]
            .get()
            .expect("indexed paint pipeline prepared")
    }
}

const COLOR_MATRIX_CONSTANTS: &[(&str, f64)] = &[("FRET_COLOR_MATRIX", 1.0)];
const COVERAGE_CONSTANTS: &[(&str, f64)] = &[("FRET_DISCARD_TRANSPARENT", 1.0)];

pub(super) fn color_matrix_constants(filtered: bool) -> &'static [(&'static str, f64)] {
    if filtered {
        COLOR_MATRIX_CONSTANTS
    } else {
        &[]
    }
}

pub(super) fn coverage_constants(target: PassTargetKey) -> &'static [(&'static str, f64)] {
    if target.writes_depth_stencil() {
        COVERAGE_CONSTANTS
    } else {
        &[]
    }
}

#[derive(Debug)]
pub(super) struct LayerBlendPipelines {
    pub(super) first: wgpu::RenderPipeline,
    pub(super) second: Option<wgpu::RenderPipeline>,
}

#[derive(Debug, Default)]
pub(super) struct BuiltinShaders {
    pub(super) shaders: [OnceLock<(wgpu::ShaderModule, wgpu::PipelineLayout)>; 6],
    paint_layouts: [OnceLock<PaintLayout>; 2],
    pub(super) srgb_blits: [OnceLock<SrgbBlit>; 4],
}

impl BuiltinShaders {
    pub(super) const QUAD: usize = 0;
    pub(super) const SPRITE: usize = 1;
    pub(super) const GLYPH: usize = 2;
    pub(super) const EXTERNAL: usize = 3;
    pub(super) const DISTANCE_GLYPH: usize = 4;
    pub(super) const SIMPLE_GLYPH: usize = 5;

    const SOURCES: [(&str, &str, &str, &str); 6] = [
        (
            debug_labels::SHADER_QUAD,
            debug_labels::PIPELINE_LAYOUT_QUAD,
            debug_labels::PIPELINE_QUAD,
            include_str!("../shaders/sdf_quad.wgsl"),
        ),
        (
            debug_labels::SHADER_SPRITE,
            debug_labels::PIPELINE_LAYOUT_SPRITE,
            debug_labels::PIPELINE_SPRITE,
            include_str!("../shaders/sprite.wgsl"),
        ),
        (
            debug_labels::SHADER_GLYPH,
            debug_labels::PIPELINE_LAYOUT_GLYPH,
            debug_labels::PIPELINE_GLYPH,
            include_str!("../shaders/glyph.wgsl"),
        ),
        (
            debug_labels::SHADER_EXTERNAL,
            debug_labels::PIPELINE_LAYOUT_EXTERNAL,
            debug_labels::PIPELINE_EXTERNAL,
            include_str!("../shaders/external_texture.wgsl"),
        ),
        (
            debug_labels::SHADER_DISTANCE_GLYPH,
            debug_labels::PIPELINE_LAYOUT_DISTANCE_GLYPH,
            debug_labels::PIPELINE_DISTANCE_GLYPH,
            include_str!("../shaders/glyph.wgsl"),
        ),
        (
            debug_labels::SHADER_SIMPLE_GLYPH,
            debug_labels::PIPELINE_LAYOUT_GLYPH,
            debug_labels::PIPELINE_SIMPLE_GLYPH,
            include_str!("../shaders/glyph.wgsl"),
        ),
    ];

    pub(super) fn source(index: usize) -> String {
        let (_, _, _, wgsl) = Self::SOURCES[index];
        let mut source = String::from(FRAME_SHADER_PRELUDE);
        source.push_str(PRIMITIVE_SHADER_PRELUDE);
        match index {
            Self::QUAD => source.extend([LINEAR_GRADIENT, GRADIENT, wgsl]),
            Self::GLYPH | Self::DISTANCE_GLYPH | Self::SIMPLE_GLYPH => {
                let (common, rest) = wgsl
                    .split_once("// --- simple glyph ---")
                    .expect("glyph common");
                let (simple, rest) = rest
                    .split_once("// --- glyph paint ---")
                    .expect("simple glyph");
                source.extend([common, GLYPH_MATH_WGSL]);
                source.push_str(&glyph_mask_wgsl());
                if index == Self::SIMPLE_GLYPH {
                    source.push_str(simple);
                } else {
                    let (paint, fragments) = rest
                        .split_once("// --- raster glyph ---")
                        .expect("glyph paint");
                    let (raster, distance) = fragments
                        .split_once("// --- distance glyph ---")
                        .expect("glyph fragments");
                    source.extend([LINEAR_GRADIENT, GRADIENT, paint]);
                    if index == Self::GLYPH {
                        source.extend([RASTER_TILE, raster]);
                    } else {
                        source.push_str(distance);
                    }
                }
            }
            _ => source.extend([IMAGE, RASTER_TILE, wgsl]),
        }
        source
    }

    fn shader(
        &self,
        renderer: &WgpuUiRenderer,
        index: usize,
        observer: super::Observer<'_>,
    ) -> &(wgpu::ShaderModule, wgpu::PipelineLayout) {
        self.shaders[index].get_or_init(|| {
            let (shader_label, layout_label, _, _) = Self::SOURCES[index];
            let source = Self::source(index);
            let span = super::prepare_span(observer, crate::PrepareStage::ShaderModule);
            let module = renderer
                .device
                .create_shader_module(wgpu::ShaderModuleDescriptor {
                    label: Some(shader_label),
                    source: wgpu::ShaderSource::Wgsl(source.into()),
                });
            drop(span);
            let layouts = [
                Some(&renderer.frame_layout),
                Some(match index {
                    Self::GLYPH | Self::SIMPLE_GLYPH => &renderer.textures_layout,
                    Self::DISTANCE_GLYPH => &renderer.sdf_layout,
                    _ => &renderer.images_layout,
                }),
            ];
            let layout = renderer
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(layout_label),
                    bind_group_layouts: &layouts[..if index == Self::QUAD { 1 } else { 2 }],
                    immediate_size: 0,
                });
            (module, layout)
        })
    }

    pub(super) fn paint_layout(
        &self,
        renderer: &WgpuUiRenderer,
        kind: IndexedPaint,
    ) -> &PaintLayout {
        self.paint_layouts[kind as usize].get_or_init(|| PaintLayout::new(renderer, kind))
    }

    pub(super) fn external_shader(
        &self,
        renderer: &WgpuUiRenderer,
        observer: super::Observer<'_>,
    ) -> &wgpu::ShaderModule {
        &self.shader(renderer, Self::EXTERNAL, observer).0
    }

    pub(super) fn scene_layer(
        &self,
        renderer: &WgpuUiRenderer,
        layout: &wgpu::PipelineLayout,
        target: PassTargetKey,
        filtered: bool,
        observer: super::Observer<'_>,
    ) -> LayerBlendPipelines {
        let module = self.external_shader(renderer, observer);
        let create = |key, entry, src_factor, dst_factor| {
            let weight = wgpu::BlendComponent {
                src_factor,
                dst_factor,
                operation: wgpu::BlendOperation::Add,
            };
            RenderPipelineSpec {
                label: debug_labels::PIPELINE_LAYER_SCENE,
                layout,
                module,
                target: key,
                vertex_entry: "vs_main",
                fragment_entry: entry,
                blend: Some(wgpu::BlendState {
                    color: weight,
                    alpha: weight,
                }),
                constants: color_matrix_constants(filtered),
            }
            .build(&renderer.device, renderer.raw_pipeline_cache(), observer)
        };
        LayerBlendPipelines {
            first: create(
                target.with_read_only_depth_stencil(),
                "fs_scene_mask",
                wgpu::BlendFactor::Zero,
                wgpu::BlendFactor::OneMinusSrcAlpha,
            ),
            second: Some(create(
                target,
                "fs_scene_source",
                wgpu::BlendFactor::One,
                wgpu::BlendFactor::One,
            )),
        }
    }

    pub(super) fn layer_blend(
        &self,
        renderer: &WgpuUiRenderer,
        target: PassTargetKey,
        mode: BlendMode,
        filtered: bool,
        destination_layout: Option<&wgpu::PipelineLayout>,
        observer: super::Observer<'_>,
    ) -> LayerBlendPipelines {
        use wgpu::{BlendComponent, BlendFactor as F, BlendOperation, BlendState};
        let blend = |src_factor, dst_factor| BlendComponent {
            src_factor,
            dst_factor,
            operation: BlendOperation::Add,
        };
        let (module, layout) = self.shader(renderer, Self::EXTERNAL, observer);
        let create = |key, label, entry, color, alpha| {
            RenderPipelineSpec {
                label,
                layout,
                module,
                target: key,
                vertex_entry: "vs_main",
                fragment_entry: entry,
                blend: Some(BlendState { color, alpha }),
                constants: color_matrix_constants(filtered),
            }
            .build(&renderer.device, renderer.raw_pipeline_cache(), observer)
        };
        let over_alpha = blend(F::One, F::OneMinusSrcAlpha);
        let (first, second) = match mode {
            BlendMode::SrcOver => (
                create(
                    target,
                    debug_labels::PIPELINE_LAYER_FILTERED,
                    "fs_main",
                    over_alpha,
                    over_alpha,
                ),
                None,
            ),
            BlendMode::Screen => (
                create(
                    target.with_read_only_depth_stencil(),
                    debug_labels::PIPELINE_LAYER_SCREEN_MASK,
                    "fs_screen_mask",
                    blend(F::Zero, F::OneMinusSrc),
                    blend(F::Zero, F::One),
                ),
                Some(create(
                    target,
                    debug_labels::PIPELINE_LAYER_SCREEN_SOURCE,
                    "fs_main",
                    blend(F::One, F::One),
                    over_alpha,
                )),
            ),
            BlendMode::Additive => (
                create(
                    target,
                    debug_labels::PIPELINE_LAYER_ADDITIVE,
                    "fs_main",
                    blend(F::One, F::One),
                    over_alpha,
                ),
                None,
            ),
            // With premultiplied colors S and D, multiply is
            // D * (1 - Sa + S) + S * (1 - Da). Keep Da intact during the first draw.
            BlendMode::Multiply => (
                create(
                    target.with_read_only_depth_stencil(),
                    debug_labels::PIPELINE_LAYER_MULTIPLY_MASK,
                    "fs_multiply_mask",
                    blend(F::Zero, F::OneMinusSrc),
                    blend(F::Zero, F::One),
                ),
                Some(create(
                    target,
                    debug_labels::PIPELINE_LAYER_MULTIPLY_SOURCE,
                    "fs_main",
                    blend(F::OneMinusDstAlpha, F::One),
                    over_alpha,
                )),
            ),
            BlendMode::SrcIn | BlendMode::Difference | BlendMode::Exclusion => (
                RenderPipelineSpec {
                    label: debug_labels::PIPELINE_LAYER_BLEND,
                    layout: destination_layout.expect("destination sampling pipeline layout"),
                    module,
                    target,
                    vertex_entry: "vs_main",
                    fragment_entry: match mode {
                        BlendMode::SrcIn => "fs_src_in",
                        BlendMode::Difference => "fs_difference",
                        BlendMode::Exclusion => "fs_exclusion",
                        _ => unreachable!(),
                    },
                    blend: None,
                    constants: color_matrix_constants(filtered),
                }
                .build(&renderer.device, renderer.raw_pipeline_cache(), observer),
                None,
            ),
            BlendMode::Darken
            | BlendMode::Lighten
            | BlendMode::Subtract
            | BlendMode::DstIn
            | BlendMode::DstOut => {
                let state = fixed_layer_blend(mode).expect("fixed-function layer mode");
                (
                    create(
                        if mode.is_destination_mask() {
                            target.with_read_only_depth_stencil()
                        } else {
                            target
                        },
                        debug_labels::PIPELINE_LAYER_BLEND,
                        match mode {
                            BlendMode::Darken => "fs_darken",
                            BlendMode::DstIn => "fs_dst_in",
                            BlendMode::DstOut => "fs_dst_out",
                            _ => "fs_main",
                        },
                        state.color,
                        state.alpha,
                    ),
                    None,
                )
            }
        };
        LayerBlendPipelines { first, second }
    }
}

impl WgpuUiRenderer {
    pub(super) fn ensure_layer_blend(
        &mut self,
        target: PassTargetKey,
        mode: BlendMode,
        filtered: bool,
        observer: super::Observer<'_>,
    ) {
        if mode.reads_destination() {
            self.ensure_filter_layouts(None);
        }
        if self.layer_pipelines.contains_key(&(target, mode, filtered)) {
            return;
        }
        let layout = self
            .backdrop_pipelines
            .as_ref()
            .map(|pipelines| &pipelines.scene_mask_layout);
        let built = self
            .shaders
            .layer_blend(self, target, mode, filtered, layout, observer);
        self.layer_pipelines.insert((target, mode, filtered), built);
    }
}

fn fixed_layer_blend(mode: BlendMode) -> Option<wgpu::BlendState> {
    use wgpu::{BlendComponent, BlendFactor as Factor, BlendOperation as Operation};

    let component = |src_factor, dst_factor, operation| BlendComponent {
        src_factor,
        dst_factor,
        operation,
    };
    let (color, alpha) = match mode {
        BlendMode::Darken | BlendMode::Lighten => (
            component(
                Factor::One,
                Factor::One,
                if mode == BlendMode::Darken {
                    Operation::Min
                } else {
                    Operation::Max
                },
            ),
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.alpha,
        ),
        BlendMode::Subtract => (
            component(Factor::One, Factor::One, Operation::ReverseSubtract),
            component(Factor::Zero, Factor::One, Operation::Add),
        ),
        BlendMode::DstIn | BlendMode::DstOut => {
            let weight = component(Factor::Zero, Factor::SrcAlpha, Operation::Add);
            (weight, weight)
        }
        _ => return None,
    };
    Some(wgpu::BlendState { color, alpha })
}

#[cfg(test)]
#[test]
fn w2a_layer_blends_match_fixed_function_contract() {
    use wgpu::{BlendFactor as Factor, BlendOperation as Operation};

    let darken = fixed_layer_blend(BlendMode::Darken).unwrap();
    let lighten = fixed_layer_blend(BlendMode::Lighten).unwrap();
    for (blend, operation) in [(darken, Operation::Min), (lighten, Operation::Max)] {
        assert_eq!(blend.color.operation, operation);
        assert_eq!(blend.color.src_factor, Factor::One);
        assert_eq!(blend.color.dst_factor, Factor::One);
        assert_eq!(
            blend.alpha,
            wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING.alpha
        );
    }
    let subtract = fixed_layer_blend(BlendMode::Subtract).unwrap();
    assert_eq!(subtract.color.operation, Operation::ReverseSubtract);
    assert_eq!(subtract.color.src_factor, Factor::One);
    assert_eq!(subtract.color.dst_factor, Factor::One);
    assert_eq!(subtract.alpha.src_factor, Factor::Zero);
    assert_eq!(subtract.alpha.dst_factor, Factor::One);
    let mask = fixed_layer_blend(BlendMode::DstIn).unwrap();
    assert_eq!(mask.color, mask.alpha);
    assert_eq!(mask.color.operation, Operation::Add);
    assert_eq!(mask.color.src_factor, Factor::Zero);
    assert_eq!(mask.color.dst_factor, Factor::SrcAlpha);
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn rejected_lazy_image_pipeline_leaves_the_slot_retryable() {
    let (adapter, device, _) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let set = PipelineSet::default();
    // A valid module with no fs_main exercises real pipeline validation on the same target.
    let wrong_shader = renderer
        .shaders
        .shader(&renderer, BuiltinShaders::SIMPLE_GLYPH, None)
        .clone();
    for (index, sprite, slot, label) in [
        (
            BuiltinShaders::EXTERNAL,
            false,
            &set.external,
            debug_labels::PIPELINE_EXTERNAL,
        ),
        (
            BuiltinShaders::SPRITE,
            true,
            &set.sprite,
            debug_labels::PIPELINE_SPRITE,
        ),
    ] {
        renderer.shaders.shaders[index]
            .set(wrong_shader.clone())
            .unwrap();
        assert!(matches!(
            set.image(&renderer, target, false, sprite),
            Err(RenderError::PipelineCreation(failed)) if failed == label
        ));
        assert!(slot.get().is_none());
        renderer.shaders.shaders[index].take();
        let pipeline = set.image(&renderer, target, false, sprite).unwrap();
        assert_eq!(slot.get(), Some(pipeline));
        assert_eq!(
            set.image(&renderer, target, false, sprite).unwrap(),
            pipeline
        );
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn shaders_validate_with_default_naga_capabilities() {
    use wgpu::naga::{
        AddressSpace, ShaderStage, StorageAccess, TypeInner,
        back::pipeline_constants::process_overrides,
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };

    let validate = |name: &str, source: &str| {
        let module = wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("{name}\n{}", err.emit_to_string(source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::default())
            .validate(&module)
            .unwrap_or_else(|err| panic!("{name}\n{}", err.emit_to_string(source)));
        (module, info)
    };
    validate(
        "QUAD_SHADER_PRELUDE",
        &format!(
            "{}\n{}",
            fret_render::QUAD_SHADER_PRELUDE,
            r"
@vertex
fn vs_main(@builtin(vertex_index) vertex: u32, @builtin(instance_index) instance: u32) -> FretVertex {
    return fret_quad_vertex(vertex, instance, 0.0);
}
@fragment
fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    let item = fret_instances[input.instance];
    return vec4<f32>(fret_clip_coverage(input, item.clip) * fret_material_opacity(item));
}
"
        ),
    );
    let reachable = |module: &wgpu::naga::Module,
                     info: &wgpu::naga::valid::ModuleInfo,
                     stage: ShaderStage,
                     entry: &str| {
        let (module, _) =
            process_overrides(module, info, Some((stage, entry)), &Default::default())
                .unwrap_or_else(|err| panic!("process_overrides({stage:?}, {entry}): {err}"));
        assert!(
            matches!(module.entry_points.as_slice(), [point]
                if point.stage == stage && point.name == entry),
            "expected exactly one {stage:?} entry named {entry}"
        );
        module
            .functions
            .iter()
            .filter_map(|(_, f)| f.name.clone())
            .collect::<Vec<_>>()
    };
    for (index, (name, ..)) in BuiltinShaders::SOURCES.into_iter().enumerate() {
        let source = BuiltinShaders::source(index);
        let (module, info) = validate(name, &source);
        if matches!(
            index,
            BuiltinShaders::QUAD
                | BuiltinShaders::GLYPH
                | BuiltinShaders::DISTANCE_GLYPH
                | BuiltinShaders::SIMPLE_GLYPH
        ) {
            assert!(!source.contains("fn fret_sample_image"));
            assert!(!source.contains("fn fret_image_vertex"));
        }
        match index {
            BuiltinShaders::QUAD => {
                let vs_main = reachable(&module, &info, ShaderStage::Vertex, "vs_main");
                let vs_scroll = reachable(&module, &info, ShaderStage::Vertex, "vs_scroll");
                assert!(
                    vs_main.len() < vs_scroll.len(),
                    "{vs_main:?} vs {vs_scroll:?}"
                );
                for forbidden in ["scroll_vertex", "scroll_bounds"] {
                    assert!(
                        !vs_main.iter().any(|h| h == forbidden),
                        "vs_main unexpectedly reaches {forbidden}"
                    );
                    assert!(
                        vs_scroll.iter().any(|h| h == forbidden),
                        "vs_scroll missing {forbidden}"
                    );
                }

                let simple = reachable(&module, &info, ShaderStage::Fragment, "fs_simple");
                let simple_clipped =
                    reachable(&module, &info, ShaderStage::Fragment, "fs_simple_clipped");
                let rounded = reachable(&module, &info, ShaderStage::Fragment, "fs_rounded");
                let shadow = reachable(&module, &info, ShaderStage::Fragment, "fs_shadow");
                let flat = reachable(&module, &info, ShaderStage::Fragment, "fs_decorated_flat");
                let basic = reachable(&module, &info, ShaderStage::Fragment, "fs_decorated_basic");
                let full = reachable(&module, &info, ShaderStage::Fragment, "fs_main");

                assert!(
                    simple.len() < simple_clipped.len(),
                    "{simple:?} vs {simple_clipped:?}"
                );
                assert!(flat.len() < basic.len(), "{flat:?} vs {basic:?}");
                assert!(basic.len() < full.len(), "{basic:?} vs {full:?}");

                for required in ["fret_simple_clip_coverage", "fret_round_contour"] {
                    assert!(
                        simple.iter().any(|h| h == required),
                        "quad fs_simple missing {required}"
                    );
                }
                for forbidden in [
                    "fret_clip_coverage",
                    "fret_polygon_coverage",
                    "fret_padding_contour",
                    "fret_affine_box_clip_coverage",
                    "fret_box_clip_distance",
                    "quad_contour",
                    "quad_contour_simple",
                    "single_outer_shadow",
                    "erf7",
                    "dash_coverage",
                    "fret_inline_color_basic",
                    "fret_inline_color",
                    "fret_mix_oklch_lab",
                ] {
                    assert!(
                        !simple.iter().any(|h| h == forbidden),
                        "quad fs_simple unexpectedly reaches {forbidden}"
                    );
                }

                assert!(
                    simple_clipped.iter().any(|h| h == "fret_clip_coverage"),
                    "quad fs_simple_clipped missing fret_clip_coverage"
                );
                for forbidden in [
                    "fret_simple_clip_coverage",
                    "quad_contour",
                    "single_outer_shadow",
                    "erf7",
                    "fret_mix_oklch_lab",
                ] {
                    assert!(
                        !simple_clipped.iter().any(|h| h == forbidden),
                        "quad fs_simple_clipped unexpectedly reaches {forbidden}"
                    );
                }

                for required in [
                    "fret_simple_clip_coverage",
                    "fret_rect_clip_coverage",
                    "quad_contour_simple",
                    "fret_inline_color_basic",
                    "quad_output",
                ] {
                    assert!(
                        flat.iter().any(|h| h == required),
                        "fs_decorated_flat missing {required}"
                    );
                }
                for forbidden in [
                    "fret_clip_coverage",
                    "fret_polygon_coverage",
                    "fret_polygon_coefficient",
                    "fret_affine_box_clip_coverage",
                    "fret_box_clip_distance",
                    "fret_padding_contour",
                    "fret_encode_inset",
                    "fret_decode_inset",
                    "quad_contour",
                    "inner_contour_coverage",
                    "single_outer_shadow",
                    "outer_shadow_mask",
                    "blurred_rounded_rect",
                    "erf7",
                    "quad_shadows",
                    "inset_hole_mask",
                    "dash_coverage",
                    "underline_pattern_coverage",
                    "border_side",
                    "ring_coverage",
                    "fret_gradient_fill",
                    "fret_gradient_position",
                    "fret_inline_color",
                    "fret_mix_oklch_lab",
                    "indexed_gradient_fill",
                    "premultiplied_oklab",
                    "premultiplied_srgb",
                ] {
                    assert!(
                        !flat.iter().any(|h| h == forbidden),
                        "fs_decorated_flat unexpectedly reaches {forbidden}"
                    );
                }

                const FORBIDDEN_COMPLEX_DECORATION: &[&str] = &[
                    "quad_shadows",
                    "inset_hole_mask",
                    "dash_coverage",
                    "underline_pattern_coverage",
                    "border_side",
                    "ring_coverage",
                    "fret_gradient_fill",
                    "fret_gradient_position",
                    "fret_inline_color",
                    "fret_mix_oklch_lab",
                    "indexed_gradient_fill",
                    "premultiplied_oklab",
                    "premultiplied_srgb",
                ];

                for required in [
                    "fret_clip_coverage",
                    "quad_contour",
                    "single_outer_shadow",
                    "erf7",
                    "fret_inline_color_basic",
                    "quad_output",
                ] {
                    assert!(
                        basic.iter().any(|h| h == required),
                        "fs_decorated_basic missing {required}"
                    );
                }
                for &forbidden in FORBIDDEN_COMPLEX_DECORATION {
                    assert!(
                        !basic.iter().any(|h| h == forbidden),
                        "fs_decorated_basic unexpectedly reaches {forbidden}"
                    );
                }

                for required in ["fret_clip_coverage", "quad_contour"] {
                    assert!(
                        rounded.iter().any(|h| h == required),
                        "fs_rounded missing {required}"
                    );
                }
                for &forbidden in FORBIDDEN_COMPLEX_DECORATION.iter().chain(&[
                    "erf7",
                    "single_outer_shadow",
                    "outer_shadow_mask",
                    "blurred_rounded_rect",
                    "fret_inline_color_basic",
                    "fret_linear_position",
                    "quad_output",
                ]) {
                    assert!(
                        !rounded.iter().any(|h| h == forbidden),
                        "fs_rounded unexpectedly reaches {forbidden}"
                    );
                }

                for required in [
                    "fret_clip_coverage",
                    "quad_contour",
                    "single_outer_shadow",
                    "erf7",
                ] {
                    assert!(
                        shadow.iter().any(|h| h == required),
                        "fs_shadow missing {required}"
                    );
                }
                for &forbidden in FORBIDDEN_COMPLEX_DECORATION.iter().chain(&[
                    "fret_inline_color_basic",
                    "fret_linear_position",
                    "quad_output",
                ]) {
                    assert!(
                        !shadow.iter().any(|h| h == forbidden),
                        "fs_shadow unexpectedly reaches {forbidden}"
                    );
                }
            }
            BuiltinShaders::GLYPH => assert!(!source.contains("fn fs_distance")),
            BuiltinShaders::DISTANCE_GLYPH => {
                assert!(source.contains("fn fs_distance"));
                assert!(!source.contains("fn fret_sample_raster_tile"));
            }
            BuiltinShaders::SIMPLE_GLYPH => {
                let simple = reachable(&module, &info, ShaderStage::Fragment, "fs_simple");
                let simple_clipped =
                    reachable(&module, &info, ShaderStage::Fragment, "fs_simple_clipped");
                assert!(
                    simple.len() < simple_clipped.len(),
                    "{simple:?} vs {simple_clipped:?}"
                );
                for required in ["fret_simple_clip_coverage", "fret_simple_glyph"] {
                    assert!(
                        simple.iter().any(|h| h == required),
                        "glyph fs_simple missing {required}"
                    );
                }
                for forbidden in [
                    "fret_clip_coverage",
                    "fret_polygon_coverage",
                    "fret_padding_contour",
                    "fret_affine_box_clip_coverage",
                    "fret_box_clip_distance",
                    "fret_gradient_fill",
                    "fret_mix_oklch_lab",
                    "fret_sample_raster_tile",
                    "fret_shade_glyph",
                ] {
                    assert!(
                        !simple.iter().any(|h| h == forbidden),
                        "glyph fs_simple unexpectedly reaches {forbidden}"
                    );
                }
                assert!(
                    simple_clipped.iter().any(|h| h == "fret_clip_coverage"),
                    "glyph fs_simple_clipped missing fret_clip_coverage"
                );
                for forbidden in [
                    "fret_simple_clip_coverage",
                    "fret_gradient_fill",
                    "fret_sample_raster_tile",
                    "fret_shade_glyph",
                ] {
                    assert!(
                        !simple_clipped.iter().any(|h| h == forbidden),
                        "glyph fs_simple_clipped unexpectedly reaches {forbidden}"
                    );
                }
            }
            _ => {}
        }
        let paint = match index {
            BuiltinShaders::QUAD => Some((
                "gradients",
                "fs_gradient",
                1,
                size_of::<fret_render::GpuGradientPayload>(),
                [0, 4, 8, 16, 144],
            )),
            BuiltinShaders::SPRITE => Some((
                "bg_images",
                "fs_bg_image",
                2,
                size_of::<fret_render::GpuBgImagePayload>(),
                [0, 4, 8, 16, 32],
            )),
            _ => None,
        };
        if let Some((storage, entry, group, row_size, offsets)) = paint {
            let (handle, data) = module
                .global_variables
                .iter()
                .find(|(_, data)| data.name.as_deref() == Some(storage))
                .unwrap();
            assert_eq!(
                data.space,
                AddressSpace::Storage {
                    access: StorageAccess::LOAD
                }
            );
            let binding = data.binding.unwrap();
            assert_eq!((binding.group, binding.binding), (group, 0));
            let TypeInner::Array { base, stride, .. } = module.types[data.ty].inner else {
                panic!("{storage} must be a storage array");
            };
            let TypeInner::Struct { ref members, span } = module.types[base].inner else {
                panic!("{storage} must contain structured rows");
            };
            assert_eq!((stride, span), (row_size as u32, row_size as u32));
            assert!(members.iter().map(|member| member.offset).eq(offsets));
            let used_by = module
                .entry_points
                .iter()
                .enumerate()
                .filter(|(index, _)| !info.get_entry_point(*index)[handle].is_empty())
                .map(|(_, point)| (point.stage, point.name.as_str()));
            assert!(used_by.eq([(ShaderStage::Fragment, entry)]));
        }
        if index == BuiltinShaders::EXTERNAL {
            let simple = reachable(&module, &info, ShaderStage::Fragment, "fs_external_simple");
            let full = reachable(&module, &info, ShaderStage::Fragment, "fs_main");
            assert!(simple.len() * 2 < full.len(), "{simple:?} vs {full:?}");
            for name in [
                "sample_simple_image",
                "sample_screen_layer",
                "load_straight",
                "fret_nearest_pixel",
                "fret_outside_clip",
                "fret_viewport_clip",
            ] {
                assert!(simple.iter().any(|helper| helper == name), "missing {name}");
            }
            for name in [
                "fret_sample_image",
                "fret_sample_raster_tile",
                "fret_address_texel",
                "fret_atlas_lod",
                "apply_color_matrix",
                "converge_highlights",
                "fret_clip_coverage",
            ] {
                assert!(
                    !simple.iter().any(|helper| helper == name),
                    "unexpected {name}"
                );
            }
            let constants = COLOR_MATRIX_CONSTANTS
                .iter()
                .map(|&(name, value)| (name.to_owned(), value))
                .collect();
            for entry in [
                "fs_main",
                "fs_darken",
                "fs_dst_in",
                "fs_scene_dst_in_underlay",
                "fs_scene_mask",
                "fs_scene_source",
                "fs_screen_mask",
                "fs_multiply_mask",
            ] {
                assert!(
                    module
                        .entry_points
                        .iter()
                        .any(|point| point.stage == ShaderStage::Fragment && point.name == entry)
                );
                for constants in [&Default::default(), &constants] {
                    process_overrides(
                        &module,
                        &info,
                        Some((ShaderStage::Fragment, entry)),
                        constants,
                    )
                    .unwrap_or_else(|err| panic!("{name} {entry}: {err}"));
                }
            }
        }
    }
    validate(
        "Fret Vello resolve",
        include_str!("../shaders/vello_resolve.wgsl"),
    );
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn cold_pipeline_workers_share_caller_modules_and_skip_warm_slots() {
    use std::sync::Mutex;
    use std::thread::{ThreadId, current};

    #[derive(Debug, Default)]
    struct Events {
        modules: Mutex<Vec<ThreadId>>,
        pipelines: Mutex<Vec<ThreadId>>,
    }
    impl crate::GpuStartupObserver for Events {
        fn prepare_started(&self, stage: crate::PrepareStage) {
            match stage {
                crate::PrepareStage::ShaderModule => {
                    self.modules.lock().unwrap().push(current().id())
                }
                crate::PrepareStage::Pipeline => {
                    self.pipelines.lock().unwrap().push(current().id())
                }
                _ => unreachable!(),
            }
        }
        fn renderer_started(&self) {}
        fn submit_started(&self) {}
        fn submit_finished(&self) {}
    }
    let (adapter, device, _) = super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let events = std::sync::Arc::new(Events::default());
    let trace: std::sync::Arc<dyn crate::GpuStartupObserver> = events.clone();
    let observer = Some(StartupObserver::Shared(&trace));
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    let used = UsedPipelines(
        UsedPipelines::QUAD
            | UsedPipelines::INDEXED_GRADIENT
            | UsedPipelines::SIMPLE_QUAD
            | UsedPipelines::GLYPH
            | UsedPipelines::SPRITE
            | UsedPipelines::EXTERNAL,
    );
    for count in 2..=4 {
        let mut cold = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let mut selected = UsedPipelines::default();
        for &bit in &[
            UsedPipelines::ROUNDED_QUAD,
            UsedPipelines::SIMPLE_QUAD,
            UsedPipelines::SIMPLE_GLYPH,
            UsedPipelines::SPRITE,
        ][..count]
        {
            selected.mark(bit);
        }
        PipelineSet::ensure_used(&mut cold, target, selected, observer).unwrap();
        let mut pipelines = events.pipelines.lock().unwrap();
        assert_eq!(pipelines.len(), count);
        pipelines.retain(|id| *id != current().id());
        assert_eq!(pipelines.len(), count - 1);
        let workers: std::collections::HashSet<_> = pipelines.drain(..).collect();
        assert_eq!(workers.len(), if count < 4 { 1 } else { 2 });
        events.modules.lock().unwrap().clear();
    }
    let borrowed = Events::default();
    let mut serial = WgpuUiRenderer::new(&device, &adapter).unwrap();
    PipelineSet::ensure_used(
        &mut serial,
        target,
        used,
        Some(StartupObserver::Borrowed(&borrowed)),
    )
    .unwrap();
    assert_eq!(*borrowed.pipelines.lock().unwrap(), [current().id(); 6]);

    let mut worker_ids = std::collections::HashSet::new();
    for round in 1..=4 {
        renderer.pipelines.clear();
        for _ in 0..2 {
            PipelineSet::ensure_used(&mut renderer, target, used, observer).unwrap();
            assert_eq!(*events.modules.lock().unwrap(), [current().id(); 4]);
            let pipelines = events.pipelines.lock().unwrap();
            assert_eq!(pipelines.len(), round * 6);
            let threads: std::collections::HashSet<_> =
                pipelines[(round - 1) * 6..].iter().copied().collect();
            assert_eq!(threads.len(), 3);
            assert!(threads.contains(&current().id()));
            assert_eq!(
                pipelines[(round - 1) * 6..]
                    .iter()
                    .filter(|&&id| id == current().id())
                    .count(),
                1
            );
            if worker_ids.is_empty() {
                worker_ids = threads;
            } else {
                assert_eq!(threads, worker_ids);
            }
        }
    }
    PipelineSet::ensure_used(
        &mut renderer,
        target,
        UsedPipelines(UsedPipelines::SIMPLE_GLYPH),
        observer,
    )
    .unwrap();
    assert_eq!(
        events.pipelines.lock().unwrap().last(),
        Some(&current().id())
    );
}

#[cfg(target_os = "windows")]
#[test]
fn builtin_pipelines_compile_with_dx12_fxc() {
    let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
    descriptor.backends = wgpu::Backends::DX12;
    descriptor.backend_options.dx12.shader_compiler = wgpu::Dx12Compiler::Fxc;
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .or_else(|_| {
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            force_fallback_adapter: true,
            ..Default::default()
        }))
    })
    .expect("DX12 adapter on Windows");
    let (device, _) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("DX12 device");
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).expect("WgpuUiRenderer::new");
    let color_target = PassTargetKey::new(wgpu::TextureFormat::Bgra8UnormSrgb);
    let depth_target = color_target
        .with_depth_format(wgpu::TextureFormat::Depth24Plus)
        .with_depth_write(true);

    let layer_target = renderer.isolated_layer_target();
    renderer.ensure_filter_stages(layer_target, super::backdrop::FilterStages::ALL, None);
    let filters = renderer
        .backdrop_pipelines
        .as_ref()
        .unwrap()
        .for_layer(layer_target);
    assert_eq!(filters.initialized_stages(), [true; 6]);

    for target in [color_target, depth_target] {
        PipelineSet::ensure_used(&mut renderer, target, UsedPipelines::ALL, None).unwrap();
        for filtered in [false, true] {
            for mode in [
                BlendMode::SrcOver,
                BlendMode::Screen,
                BlendMode::Additive,
                BlendMode::Multiply,
                BlendMode::Darken,
                BlendMode::DstIn,
                BlendMode::DstOut,
                BlendMode::SrcIn,
                BlendMode::Difference,
                BlendMode::Exclusion,
            ] {
                renderer.ensure_layer_blend(target, mode, filtered, None);
            }
        }
        renderer.ensure_backdrop_pipelines(
            (target, renderer.isolated_layer_target()),
            None,
            super::backdrop::BackdropUsage {
                builtin_composite: true,
                captures_in_layer: true,
                coverage: true,
                material_coverage: true,
                scene_layers: [true; 2],
                scene_masks: [true; 6],
                filtered_scene_coverage: true,
            },
        );
    }
}

#[cfg(test)]
#[test]
fn used_pipelines_selected_resolves_quad_and_clip_lattice() {
    use UsedPipelines as P;
    let select = |bits| UsedPipelines(bits).selected();
    assert_eq!(
        select(P::ROUNDED_QUAD | P::COMPLEX_QUAD_SHAPE),
        UsedPipelines(P::ROUNDED_QUAD)
    );
    assert_eq!(
        select(P::SHADOW_QUAD | P::COMPLEX_QUAD_SHAPE),
        UsedPipelines(P::SHADOW_QUAD)
    );
    assert_eq!(
        select(P::ROUNDED_QUAD | P::DECORATED_FLAT),
        UsedPipelines(P::DECORATED_FLAT)
    );
    assert_eq!(
        select(P::ROUNDED_QUAD | P::DECORATED_FLAT | P::COMPLEX_QUAD_SHAPE),
        UsedPipelines(P::DECORATED_QUAD)
    );
    assert_eq!(
        select(P::SHADOW_QUAD | P::DECORATED_FLAT),
        UsedPipelines(P::DECORATED_QUAD)
    );
    assert_eq!(
        select(P::QUAD | P::DECORATED_FLAT | P::COMPLEX_QUAD_SHAPE),
        UsedPipelines(P::QUAD)
    );
    assert_eq!(
        select(P::INDEXED_GRADIENT | P::DECORATED_FLAT | P::SHADOW_QUAD),
        UsedPipelines(P::INDEXED_GRADIENT)
    );
    assert_eq!(
        select(P::SIMPLE_QUAD | P::SIMPLE_QUAD_CLIPPED),
        UsedPipelines(P::SIMPLE_QUAD_CLIPPED)
    );
    assert_eq!(
        select(P::SIMPLE_GLYPH | P::SIMPLE_GLYPH_CLIPPED),
        UsedPipelines(P::SIMPLE_GLYPH_CLIPPED)
    );
    assert_eq!(
        select(P::GLYPH | P::SIMPLE_GLYPH | P::SIMPLE_GLYPH_CLIPPED),
        UsedPipelines(P::GLYPH)
    );
    let mut set = PipelineSet::default();
    let slots = set.slots();
    let mut slot_bits = 0u32;
    for slot in &slots {
        assert_eq!(
            slot_bits & slot.bit,
            0,
            "duplicate slot bit {:#x}",
            slot.bit
        );
        slot_bits |= slot.bit;
    }
    assert_eq!(slot_bits, P::ALL.0);
}

#[derive(Clone)]
struct BuiltinPipeline {
    label: &'static str,
    layout: wgpu::PipelineLayout,
    module: wgpu::ShaderModule,
    target: PassTargetKey,
    vertex_entry: &'static str,
    fragment_entry: &'static str,
}

impl BuiltinPipeline {
    #[cfg(not(target_arch = "wasm32"))]
    fn checked_build(
        &self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        observer: super::Observer<'_>,
    ) -> Result<wgpu::RenderPipeline, RenderError> {
        let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
        let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let result = self.spec().build(device, cache, observer);
        // Pop all scopes before checking any result. Only publish confirmed successes.
        let errors = [validation.pop(), memory.pop(), internal.pop()];
        if errors.into_iter().all(|error| {
            matches!(
                super::registry::poll_validation(error),
                std::task::Poll::Ready(None)
            )
        }) {
            Ok(result)
        } else {
            Err(RenderError::PipelineCreation(self.label))
        }
    }

    fn spec(&self) -> RenderPipelineSpec<'_> {
        RenderPipelineSpec {
            label: self.label,
            layout: &self.layout,
            module: &self.module,
            target: self.target,
            vertex_entry: self.vertex_entry,
            fragment_entry: self.fragment_entry,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            constants: coverage_constants(self.target),
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct RenderPipelineSpec<'a> {
    pub(super) label: &'static str,
    pub(super) layout: &'a wgpu::PipelineLayout,
    pub(super) module: &'a wgpu::ShaderModule,
    pub(super) target: PassTargetKey,
    pub(super) vertex_entry: &'static str,
    pub(super) fragment_entry: &'static str,
    pub(super) blend: Option<wgpu::BlendState>,
    pub(super) constants: &'a [(&'a str, f64)],
}

impl RenderPipelineSpec<'_> {
    pub(super) fn build(
        self,
        device: &wgpu::Device,
        cache: Option<&wgpu::PipelineCache>,
        observer: Option<&dyn crate::GpuStartupObserver>,
    ) -> wgpu::RenderPipeline {
        let Self {
            label,
            layout,
            module,
            target,
            vertex_entry,
            fragment_entry,
            blend,
            constants,
        } = self;
        let _span = observer.map(|observer| {
            observer.pipeline_started(crate::PipelineInfo {
                label,
                vertex_entry,
                fragment_entry,
                target,
            });
            super::PrepareSpan(observer, std::marker::PhantomData)
        });
        device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some(label),
            layout: Some(layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some(vertex_entry),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: target.cull_mode(),
                ..Default::default()
            },
            depth_stencil: target.depth_stencil(),
            multisample: wgpu::MultisampleState {
                count: target.sample_count(),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some(fragment_entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants,
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: target.color_format(),
                    blend,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache,
        })
    }
}
