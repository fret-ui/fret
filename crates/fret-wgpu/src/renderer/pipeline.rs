//! Built-in pipeline creation and layer blend states.

use super::{
    PassTargetKey, WgpuUiRenderer,
    indexed_paint::{IndexedPaint, PaintLayout},
    presentation::SrgbBlit,
    primitive_shader::{GRADIENT, IMAGE, PRIMITIVE_SHADER_PRELUDE, RASTER_TILE},
};
use crate::debug_labels;
use fret_render::glyph::{GLYPH_MATH_WGSL, glyph_mask_wgsl};
use fret_render::{BlendMode, FRAME_SHADER_PRELUDE};
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, Default)]
pub(super) struct UsedPipelines(u8);

impl UsedPipelines {
    pub(super) const SIMPLE_QUAD: u8 = 1 << 0;
    pub(super) const QUAD: u8 = 1 << 1;
    pub(super) const GRADIENT_QUAD: u8 = 1 << 2;
    pub(super) const SPRITE: u8 = 1 << 3;
    pub(super) const BG_IMAGE: u8 = 1 << 4;
    pub(super) const GLYPH: u8 = 1 << 5;
    pub(super) const DISTANCE_GLYPH: u8 = 1 << 6;
    pub(super) const EXTERNAL: u8 = 1 << 7;
    #[cfg(target_os = "windows")]
    #[cfg(test)]
    const ALL: Self = Self(u8::MAX);

    pub(super) fn mark(&mut self, bit: u8) {
        self.0 |= bit;
    }

    pub(super) fn has(self, bit: u8) -> bool {
        self.0 & bit != 0
    }

    pub(super) fn is_empty(self) -> bool {
        self.0 == 0
    }
}

#[derive(Debug, Default)]
pub(super) struct PipelineSet {
    pub(super) simple_quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) quad: OnceLock<wgpu::RenderPipeline>,
    pub(super) sprite: OnceLock<wgpu::RenderPipeline>,
    pub(super) glyph: OnceLock<wgpu::RenderPipeline>,
    pub(super) distance_glyph: OnceLock<wgpu::RenderPipeline>,
    pub(super) external: OnceLock<wgpu::RenderPipeline>,
    pub(super) paint: [OnceLock<wgpu::RenderPipeline>; 2],
}

impl PipelineSet {
    pub(super) fn ensure_used(
        &self,
        renderer: &WgpuUiRenderer,
        target: PassTargetKey,
        used: UsedPipelines,
        observer: super::Observer<'_>,
    ) {
        if used.has(UsedPipelines::SIMPLE_QUAD) {
            self.simple_quad.get_or_init(|| {
                renderer.shaders.builtin_pipeline(
                    renderer,
                    0,
                    debug_labels::PIPELINE_SIMPLE_QUAD,
                    "fs_simple",
                    target,
                    observer,
                )
            });
        }
        if used.has(UsedPipelines::QUAD) {
            self.quad.get_or_init(|| {
                renderer.shaders.builtin_pipeline(
                    renderer,
                    4,
                    BuiltinShaders::SOURCES[4].2,
                    "fs_main",
                    target,
                    observer,
                )
            });
        }
        if used.has(UsedPipelines::SPRITE) {
            self.sprite.get_or_init(|| {
                renderer.shaders.builtin_pipeline(
                    renderer,
                    1,
                    BuiltinShaders::SOURCES[1].2,
                    "fs_main",
                    target,
                    observer,
                )
            });
        }
        if used.has(UsedPipelines::GLYPH) {
            self.glyph.get_or_init(|| {
                renderer.shaders.builtin_pipeline(
                    renderer,
                    2,
                    BuiltinShaders::SOURCES[2].2,
                    "fs_main",
                    target,
                    observer,
                )
            });
        }
        if used.has(UsedPipelines::DISTANCE_GLYPH) {
            self.distance_glyph.get_or_init(|| {
                renderer
                    .shaders
                    .distance_glyph_pipeline(renderer, target, observer)
            });
        }
        if used.has(UsedPipelines::EXTERNAL) {
            self.external.get_or_init(|| {
                renderer.shaders.builtin_pipeline(
                    renderer,
                    3,
                    BuiltinShaders::SOURCES[3].2,
                    "fs_main",
                    target,
                    observer,
                )
            });
        }
        if used.has(UsedPipelines::GRADIENT_QUAD) {
            self.ensure_paint(renderer, target, IndexedPaint::Gradient, observer);
        }
        if used.has(UsedPipelines::BG_IMAGE) {
            self.ensure_paint(renderer, target, IndexedPaint::BgImage, observer);
        }
    }

    fn ensure_paint(
        &self,
        renderer: &WgpuUiRenderer,
        target: PassTargetKey,
        kind: IndexedPaint,
        observer: super::Observer<'_>,
    ) -> &wgpu::RenderPipeline {
        self.paint[kind as usize].get_or_init(|| {
            let layout = renderer.shaders.paint_layout(renderer, kind);
            let (module_index, label, entry) = match kind {
                IndexedPaint::Gradient => {
                    (4, debug_labels::PIPELINE_INDEXED_GRADIENT, "fs_gradient")
                }
                IndexedPaint::BgImage => (1, debug_labels::PIPELINE_INDEXED_IMAGE, "fs_bg_image"),
            };
            RenderPipelineSpec {
                label,
                layout: &layout.pipeline,
                module: &renderer.shaders.shader(renderer, module_index, observer).0,
                target,
                vertex_entry: "vs_main",
                fragment_entry: entry,
                blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                constants: coverage_constants(target),
            }
            .build(&renderer.device, renderer.raw_pipeline_cache(), observer)
        })
    }

    pub(super) fn simple_quad(&self) -> &wgpu::RenderPipeline {
        self.simple_quad
            .get()
            .expect("simple quad pipeline prepared")
    }

    pub(super) fn quad(&self) -> &wgpu::RenderPipeline {
        self.quad.get().expect("quad pipeline prepared")
    }

    pub(super) fn sprite(&self) -> &wgpu::RenderPipeline {
        self.sprite.get().expect("sprite pipeline prepared")
    }

    pub(super) fn glyph(&self) -> &wgpu::RenderPipeline {
        self.glyph.get().expect("glyph pipeline prepared")
    }

    pub(super) fn distance_glyph(&self) -> &wgpu::RenderPipeline {
        self.distance_glyph
            .get()
            .expect("distance glyph pipeline prepared")
    }

    pub(super) fn external(&self) -> &wgpu::RenderPipeline {
        self.external.get().expect("external pipeline prepared")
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
    const SOURCES: [(&str, &str, &str, &str); 6] = [
        (
            debug_labels::SHADER_SIMPLE_QUAD,
            debug_labels::PIPELINE_LAYOUT_QUAD,
            debug_labels::PIPELINE_SIMPLE_QUAD,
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
            debug_labels::SHADER_QUAD,
            debug_labels::PIPELINE_LAYOUT_QUAD,
            debug_labels::PIPELINE_QUAD,
            include_str!("../shaders/sdf_quad.wgsl"),
        ),
        (
            debug_labels::SHADER_DISTANCE_GLYPH,
            debug_labels::PIPELINE_LAYOUT_DISTANCE_GLYPH,
            debug_labels::PIPELINE_DISTANCE_GLYPH,
            include_str!("../shaders/glyph.wgsl"),
        ),
    ];

    pub(super) fn source(index: usize) -> String {
        let (_, _, _, wgsl) = Self::SOURCES[index];
        let mut source = String::from(FRAME_SHADER_PRELUDE);
        source.push_str(PRIMITIVE_SHADER_PRELUDE);
        match index {
            0 | 4 => {
                let (vertex, fragments) = wgsl
                    .split_once("// --- simple quad ---")
                    .expect("quad vertex");
                let (simple, decorated) = fragments
                    .split_once("// --- decorated quad ---")
                    .expect("quad fragments");
                source.push_str(vertex);
                if index == 0 {
                    source.push_str(simple);
                } else {
                    source.extend([GRADIENT, decorated]);
                }
            }
            2 | 5 => {
                let (common, fragments) = wgsl
                    .split_once("// --- raster glyph ---")
                    .expect("glyph common");
                let (raster, distance) = fragments
                    .split_once("// --- distance glyph ---")
                    .expect("glyph fragments");
                // Both glyph paths support gradient text and managed material hooks.
                source.extend([GRADIENT, common, GLYPH_MATH_WGSL]);
                source.push_str(&glyph_mask_wgsl());
                if index == 2 {
                    source.extend([RASTER_TILE, raster]);
                } else {
                    source.push_str(distance);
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
                    2 => &renderer.textures_layout,
                    5 => &renderer.sdf_layout,
                    _ => &renderer.images_layout,
                }),
            ];
            let layout = renderer
                .device
                .create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                    label: Some(layout_label),
                    bind_group_layouts: &layouts[..if matches!(index, 0 | 4) { 1 } else { 2 }],
                    immediate_size: 0,
                });
            (module, layout)
        })
    }

    fn builtin_pipeline(
        &self,
        renderer: &WgpuUiRenderer,
        index: usize,
        label: &'static str,
        entry: &str,
        target: PassTargetKey,
        observer: super::Observer<'_>,
    ) -> wgpu::RenderPipeline {
        let (module, layout) = self.shader(renderer, index, observer);
        RenderPipelineSpec {
            label,
            layout,
            module,
            target,
            vertex_entry: "vs_main",
            fragment_entry: entry,
            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            constants: coverage_constants(target),
        }
        .build(&renderer.device, renderer.raw_pipeline_cache(), observer)
    }

    pub(super) fn paint_layout(
        &self,
        renderer: &WgpuUiRenderer,
        kind: IndexedPaint,
    ) -> &PaintLayout {
        self.paint_layouts[kind as usize].get_or_init(|| PaintLayout::new(renderer, kind))
    }

    pub(super) fn distance_glyph_pipeline(
        &self,
        renderer: &WgpuUiRenderer,
        target: PassTargetKey,
        observer: super::Observer<'_>,
    ) -> wgpu::RenderPipeline {
        self.builtin_pipeline(
            renderer,
            5,
            debug_labels::PIPELINE_DISTANCE_GLYPH,
            "fs_distance",
            target,
            observer,
        )
    }

    pub(super) fn external_shader(
        &self,
        renderer: &WgpuUiRenderer,
        observer: super::Observer<'_>,
    ) -> &wgpu::ShaderModule {
        &self.shader(renderer, 3, observer).0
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
        let (module, layout) = self.shader(renderer, 3, observer);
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
    pub(super) fn ensure_used_pipelines(
        &mut self,
        target: PassTargetKey,
        used: UsedPipelines,
        observer: super::Observer<'_>,
    ) {
        self.pipelines.entry(target).or_default();
        if !used.is_empty() {
            self.pipelines[&target].ensure_used(self, target, used, observer);
        }
    }

    pub(super) fn ensure_layer_blend(
        &mut self,
        target: PassTargetKey,
        mode: BlendMode,
        filtered: bool,
        observer: super::Observer<'_>,
    ) {
        if mode.reads_destination() {
            self.ensure_filter_pipelines(observer);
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
    for (index, (name, ..)) in BuiltinShaders::SOURCES.into_iter().enumerate() {
        let source = BuiltinShaders::source(index);
        let (module, info) = validate(name, &source);
        if matches!(index, 0 | 2 | 5) {
            assert!(!source.contains("fn fret_sample_image"));
            assert!(!source.contains("fn fret_image_vertex"));
        }
        match index {
            0 => {
                assert!(!source.contains("fn fret_gradient_fill"));
                assert!(!source.contains("fn fret_mix_oklch_lab"));
                assert!(!source.contains("fn quad_color"));
                assert!(source.len() * 2 < BuiltinShaders::source(4).len());
            }
            2 => assert!(!source.contains("fn fs_distance")),
            5 => {
                assert!(source.contains("fn fs_distance"));
                assert!(!source.contains("fn fret_sample_raster_tile"));
            }
            _ => {}
        }
        if index == 0 {
            assert!(module.entry_points.iter().any(|point| {
                point.stage == ShaderStage::Fragment && point.name == "fs_simple"
            }));
        }
        let paint = match index {
            4 => Some((
                "gradients",
                "fs_gradient",
                1,
                size_of::<fret_render::GpuGradientPayload>(),
                [0, 4, 8, 16, 144],
            )),
            1 => Some((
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
        if index == 3 {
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

    for target in [color_target, depth_target] {
        let set = PipelineSet::default();
        set.ensure_used(&renderer, target, UsedPipelines::ALL, None);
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
            true,
            [true, true],
            [true; 6],
            true,
        );
    }
}

pub(super) struct RenderPipelineSpec<'a> {
    pub(super) label: &'static str,
    pub(super) layout: &'a wgpu::PipelineLayout,
    pub(super) module: &'a wgpu::ShaderModule,
    pub(super) target: PassTargetKey,
    pub(super) vertex_entry: &'a str,
    pub(super) fragment_entry: &'a str,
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
        let _span = super::prepare_span(observer, crate::PrepareStage::Pipeline);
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
