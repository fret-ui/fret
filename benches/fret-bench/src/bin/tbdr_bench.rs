#![forbid(unsafe_code)]

use std::time::Instant;

use fret_core::text::{ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle};
use fret_render::{
    AlphaMode, BorderWidths, Color, ColorTransfer, Corners, DrawCmd, DrawList, QuadPaint, Rect,
    TextureId, UiSurface, UvRect,
};
use fret_wgpu::{
    BackdropSource, ExternalTextureDesc, FrameStats, PassTargetKey, PrepareConfig,
    RenderBudgetPreset, TextureSamplerDesc, UiPassState, UiRenderPass, WgpuUiRenderer,
};
use serde::Serialize;

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
const TARGET: PassTargetKey = PassTargetKey::new(FORMAT);
const LOGICAL_SIZE: [f32; 2] = [1280.0, 720.0];
const WARMUP_FRAMES: usize = 4;
const SAMPLE_FRAMES: usize = 16;

#[derive(Serialize)]
struct TbdrRow {
    workload: String,
    scale: f32,
    physical_px: [u32; 2],
    median_ms: f64,
    p95_ms: f64,
    draw_calls: u32,
    instance_upload_bytes: u64,
    atlas_upload_bytes: u64,
    atlas_pages: usize,
    atlas_bytes: u64,
    cold_atlas_rasterizations: u32,
    atlas_rasterizations: u32,
    glyph_evictions: u32,
    budget_dropped_glyphs: u32,
    layer_pass_count: u32,
    filter_pass_count: u32,
    backdrop_copy_bytes: u64,
    peak_offscreen_attachment_bytes: u64,
    peak_vram_estimate_bytes: u64,
    pass_pixel_traffic: u64,
}

fn main() {
    let instance = wgpu::Instance::default();
    let adapter =
        pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
            .expect("native wgpu adapter");
    let info = adapter.get_info();
    let recommended = RenderBudgetPreset::recommended_for(&adapter);
    let (device, queue) =
        pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default()))
            .expect("wgpu device");

    let mut rows = Vec::new();
    for scale in [1.0f32, 1.5, 2.0] {
        rows.push(run_inline(&adapter, &device, &queue, scale));
        rows.push(run_external(&adapter, &device, &queue, scale));
        for cards in [1usize, 4, 8, 16] {
            rows.push(run_backdrop(&adapter, &device, &queue, scale, cards));
        }
    }
    for scale in [1.5f32, 2.0] {
        for (label, preset) in [
            ("Compact", RenderBudgetPreset::Compact),
            ("Balanced", RenderBudgetPreset::Balanced),
            ("Desktop", RenderBudgetPreset::Desktop),
        ] {
            rows.push(run_cjk_atlas(
                &adapter, &device, &queue, scale, label, preset,
            ));
        }
    }

    let report = serde_json::json!({
        "adapter": info.name,
        "backend": format!("{:?}", info.backend),
        "device_type": format!("{:?}", info.device_type),
        "recommended_preset": format!("{recommended:?}"),
        "logical_size": LOGICAL_SIZE,
        "rows": rows,
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("serialize tbdr report")
    );
}

fn physical_extent(scale: f32) -> [u32; 2] {
    [
        (LOGICAL_SIZE[0] * scale).round() as u32,
        (LOGICAL_SIZE[1] * scale).round() as u32,
    ]
}

fn push_card(
    list: &mut DrawList,
    bounds: Rect,
    fill: Color,
    corners: Corners,
    border: f32,
    border_color: Color,
) {
    let mut paint = QuadPaint::default();
    paint.corners = corners;
    paint.border_color = border_color;
    list.push_quad(bounds, fill, BorderWidths::all(border), 1.0, paint);
}

fn create_target(
    device: &wgpu::Device,
    size: [u32; 2],
    extra_usage: wgpu::TextureUsages,
) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("TBDR benchmark render target"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | extra_usage,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    (texture, view)
}

fn make_text_cache() -> TextLayoutCache {
    let mut cache = TextLayoutCache::new();
    cache.register_font_bytes(include_bytes!(
        "../../../../registries/fret-ui-app/fonts/InterVariable.ttf"
    ));
    cache
}

fn make_cjk_text_cache() -> (TextLayoutCache, bool) {
    let mut cache = make_text_cache();
    let candidates = [
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "C:\\Windows\\Fonts\\msyh.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path)
            && cache.register_font_bytes(&bytes) > 0
        {
            return (cache, true);
        }
    }
    (cache, false)
}

fn shape_into(
    cache: &mut TextLayoutCache,
    text: &str,
    size_px: f32,
    origin: [f32; 2],
    color: Color,
    list: &mut DrawList,
) {
    let mut paragraph = ShapedParagraph::default();
    let style = TextStyle::default().with(|s| {
        s.font_size = fret_core::layout::Length::Px(size_px);
    });
    cache.shape_paragraph(&ParagraphShapeRequest::new(text, style), &mut paragraph);
    paragraph
        .emit_draw_list(origin, color, list)
        .expect("emit glyphs");
}

#[allow(clippy::too_many_arguments)]
fn sample_gpu(
    workload: String,
    scale: f32,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut WgpuUiRenderer,
    state: &mut UiPassState,
    text: &TextLayoutCache,
    list: &DrawList,
    use_backdrop_source: bool,
) -> TbdrRow {
    let px = physical_extent(scale);
    let surface = UiSurface::Offscreen {
        width: LOGICAL_SIZE[0],
        height: LOGICAL_SIZE[1],
        scale_factor: scale,
    };
    let (target_tex, target_view) = create_target(
        device,
        px,
        if use_backdrop_source {
            wgpu::TextureUsages::COPY_SRC
        } else {
            wgpu::TextureUsages::empty()
        },
    );
    let mut times_ms = Vec::with_capacity(SAMPLE_FRAMES);
    let mut cold_rasterizations = 0u32;
    let mut last_stats = FrameStats::default();

    for frame in 0..(WARMUP_FRAMES + SAMPLE_FRAMES) {
        let start = Instant::now();
        renderer
            .prepare_with(
                state,
                queue,
                list,
                TARGET,
                surface,
                PrepareConfig::new().with_fonts(text),
            )
            .expect("prepare frame");

        let mut encoder = device.create_command_encoder(&Default::default());
        if use_backdrop_source {
            {
                let _seed = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("TBDR scene clear"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &target_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: 0.08,
                                g: 0.12,
                                b: 0.18,
                                a: 1.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                });
            }
            renderer
                .prepare_layers(state, &mut encoder, px, BackdropSource::Copy(&target_tex))
                .expect("prepare layers");
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("TBDR UI main pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &target_view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: if use_backdrop_source {
                            wgpu::LoadOp::Load
                        } else {
                            wgpu::LoadOp::Clear(wgpu::Color::BLACK)
                        },
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer
                .render_screen(state, &mut UiRenderPass::new(&mut pass, px))
                .expect("render screen");
        }
        let submission = queue.submit([encoder.finish()]);
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submission),
                timeout: None,
            })
            .expect("poll frame");
        let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
        if frame == 0 {
            cold_rasterizations = state.last_stats().atlas_rasterizations;
        }
        if frame >= WARMUP_FRAMES {
            times_ms.push(elapsed_ms);
            last_stats = state.last_stats();
        }
    }
    times_ms.sort_by(f64::total_cmp);
    let median_ms = times_ms[times_ms.len() / 2];
    let p95_ms = times_ms[(times_ms.len() * 95 / 100).min(times_ms.len() - 1)];
    TbdrRow {
        workload,
        scale,
        physical_px: px,
        median_ms: (median_ms * 1000.0).round() / 1000.0,
        p95_ms: (p95_ms * 1000.0).round() / 1000.0,
        draw_calls: last_stats.draw_calls,
        instance_upload_bytes: last_stats.instance_upload_bytes,
        atlas_upload_bytes: last_stats.atlas_upload_bytes,
        atlas_pages: last_stats.atlas_pages,
        atlas_bytes: last_stats.atlas_bytes,
        cold_atlas_rasterizations: cold_rasterizations,
        atlas_rasterizations: last_stats.atlas_rasterizations,
        glyph_evictions: last_stats.glyph_evictions,
        budget_dropped_glyphs: last_stats.budget_dropped_glyphs,
        layer_pass_count: last_stats.layer_pass_count,
        filter_pass_count: last_stats.filter_pass_count,
        backdrop_copy_bytes: last_stats.backdrop_copy_bytes,
        peak_offscreen_attachment_bytes: last_stats.peak_offscreen_attachment_bytes,
        peak_vram_estimate_bytes: last_stats.peak_vram_estimate_bytes,
        pass_pixel_traffic: last_stats.pass_pixel_traffic,
    }
}

fn run_inline(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scale: f32,
) -> TbdrRow {
    let mut renderer = WgpuUiRenderer::new(device, adapter).expect("renderer");
    let mut state = renderer.create_pass_state();
    let mut text = make_text_cache();
    let mut list = DrawList::new();
    list.set_font_scope(text.font_scope());
    for i in 0..2000usize {
        let col = (i % 50) as f32;
        let row = (i / 50) as f32;
        push_card(
            &mut list,
            Rect::new(col * 25.0 + 4.0, row * 17.5 + 4.0, 21.0, 14.0),
            Color::from_srgb8(36 + (i % 64) as u8, 52, 74, 255),
            Corners::all(3.0),
            1.0,
            Color::from_srgb8(76, 98, 128, 255),
        );
    }
    for i in 0..256usize {
        let x = (i % 16) as f32 * 78.0 + 12.0;
        let y = (i / 16) as f32 * 42.0 + 18.0;
        shape_into(
            &mut text,
            "Item 042",
            12.0,
            [x, y],
            Color::from_srgb8(232, 238, 246, 255),
            &mut list,
        );
    }
    sample_gpu(
        "TBDR-Inline".into(),
        scale,
        device,
        queue,
        &mut renderer,
        &mut state,
        &text,
        &list,
        false,
    )
}

fn run_external(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scale: f32,
) -> TbdrRow {
    let mut renderer = WgpuUiRenderer::new(device, adapter).expect("renderer");
    let mut state = renderer.create_pass_state();
    let mut text = make_text_cache();
    let ext_px = physical_extent(scale);
    let (_ext_tex, ext_view) = create_target(device, ext_px, wgpu::TextureUsages::TEXTURE_BINDING);
    let tex_id = TextureId(1);
    renderer
        .register_external_texture(
            tex_id,
            ExternalTextureDesc::new(
                ext_view,
                ColorTransfer::Linear,
                AlphaMode::Premultiplied,
                TextureSamplerDesc::LINEAR,
            ),
        )
        .expect("register external texture");

    let mut list = DrawList::new();
    list.set_font_scope(text.font_scope());
    list.push(DrawCmd::ExternalTexture {
        bounds: Rect::new(0.0, 0.0, LOGICAL_SIZE[0], LOGICAL_SIZE[1]),
        texture: tex_id,
        uv: UvRect::FULL,
        tint: Color::WHITE,
        paint: None,
    });
    for i in 0..128usize {
        let x = (i % 8) as f32 * 156.0 + 12.0;
        let y = (i / 8) as f32 * 42.0 + 16.0;
        push_card(
            &mut list,
            Rect::new(x, y, 144.0, 34.0),
            Color::from_srgb8(20, 26, 34, 210),
            Corners::all(6.0),
            1.0,
            Color::from_srgb8(70, 84, 102, 220),
        );
        shape_into(
            &mut text,
            "HUD Panel",
            13.0,
            [x + 10.0, y + 10.0],
            Color::WHITE,
            &mut list,
        );
    }
    sample_gpu(
        "TBDR-External".into(),
        scale,
        device,
        queue,
        &mut renderer,
        &mut state,
        &text,
        &list,
        false,
    )
}

fn run_backdrop(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scale: f32,
    cards: usize,
) -> TbdrRow {
    let mut renderer = WgpuUiRenderer::new(device, adapter).expect("renderer");
    let mut state = renderer.create_pass_state();
    let mut text = make_text_cache();
    let mut list = DrawList::new();
    list.set_font_scope(text.font_scope());
    for i in 0..64usize {
        let col = (i % 8) as f32;
        let row = (i / 8) as f32;
        push_card(
            &mut list,
            Rect::new(col * 160.0 + 8.0, row * 90.0 + 8.0, 144.0, 74.0),
            Color::from_srgb8(42 + (i * 3) as u8, 88, 140 + (i % 80) as u8, 255),
            Corners::all(10.0),
            0.0,
            Color::TRANSPARENT,
        );
    }
    let cols = cards.min(4);
    for i in 0..cards {
        let col = (i % cols) as f32;
        let row = (i / cols) as f32;
        let bounds = Rect::new(40.0 + col * 295.0, 36.0 + row * 164.0, 276.0, 146.0);
        list.push(DrawCmd::BackdropBlur {
            bounds,
            corners: Corners::all(14.0),
            radius: 16.0,
            opacity: 0.92,
            saturation: 1.2,
        });
        push_card(
            &mut list,
            bounds,
            Color::from_srgb8(24, 30, 40, 128),
            Corners::all(14.0),
            1.0,
            Color::from_srgb8(255, 255, 255, 48),
        );
        shape_into(
            &mut text,
            "Frosted Glass Card",
            14.0,
            [bounds.x + 16.0, bounds.y + 18.0],
            Color::WHITE,
            &mut list,
        );
    }
    sample_gpu(
        format!("TBDR-Backdrop-{cards}"),
        scale,
        device,
        queue,
        &mut renderer,
        &mut state,
        &text,
        &list,
        true,
    )
}

fn run_cjk_atlas(
    adapter: &wgpu::Adapter,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    scale: f32,
    tier: &str,
    preset: RenderBudgetPreset,
) -> TbdrRow {
    let mut renderer = WgpuUiRenderer::new(device, adapter).expect("renderer");
    renderer.set_glyph_atlas_budget(preset.glyph_atlas_budget());
    let mut state = renderer.create_pass_state();
    let (mut text, cjk_loaded) = make_cjk_text_cache();
    let mut list = DrawList::new();
    list.set_font_scope(text.font_scope());
    let samples = [
        "性能分析与渲染管线帧率监控系统架构设计验证 Frame 0123456789",
        "统一内存架构 Apple Silicon Metal TBDR 瓦片着色器带宽测量基准",
        "无障碍树增量投影与离屏显存预算测试及焦点路径闭合状态机模型",
        "高分辨率文本塑形双向混排连字边界光栅化抗锯齿校准 Mixed CJK",
        "交互响应延迟滚动惯性弹性阻尼触控板缩放平滑曲线物理仿真算法",
        "图层合成高斯模糊毛玻璃背景拷贝纹理图集分页淘汰回收策略检验",
        "代码编辑器虚拟滚动语法高亮折叠行号缩进多光标输入法候选窗体",
        "数据表格树形视图列固定分组排序筛选框选拖拽与跨容器重排协议",
        "节点图贝塞尔连线端口吸附时间轴关键帧曲线插值编辑器工程实践",
        "模块化编译增量缓存语义检查二进制契约沙箱隔离零拷贝渲染提交",
    ];
    for row in 0..30usize {
        let size_px = 11.0 + (row % 6) as f32 * 3.0;
        let line = samples[row % samples.len()];
        shape_into(
            &mut text,
            line,
            size_px,
            [16.0, 10.0 + row as f32 * 23.0],
            Color::WHITE,
            &mut list,
        );
    }
    let suffix = if cjk_loaded { "" } else { "-Fallback" };
    sample_gpu(
        format!("TBDR-CJK-Atlas-{tier}{suffix}"),
        scale,
        device,
        queue,
        &mut renderer,
        &mut state,
        &text,
        &list,
        false,
    )
}
