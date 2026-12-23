//! Native custom-pass window host AND headless Metal/Vulkan visual capture runner
//! for `three_kingdoms_menu`.

use std::{path::Path, time::Duration};

use fret_a11y::Accessibility;
use fret_core::{InputEvent, InputResponse, NodeId, UiTree, WakeDemand, text::TextLayoutCache};
use fret_render::UiSurface;

use super::{
    gpu::Gpu,
    state::{Result, SIZE, Showcase},
};

#[path = "../support/custom_pass_host.rs"]
mod custom_pass_host;
use custom_pass_host::{CustomPassScene, WindowSpec};

pub fn capture_headless_suite(out_dir: &Path) -> Result<()> {
    capture_suite(out_dir, SIZE, false)
}

pub fn capture_ux(out_dir: &Path) -> Result<()> {
    capture_suite(out_dir, [960, 540], true)
}

fn capture_suite(out_dir: &Path, size: [u32; 2], compact: bool) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))?;
    let mut app = Showcase::new()?;
    let mut gpu = Gpu::new(&adapter, wgpu::TextureFormat::Rgba8UnormSrgb, &app)?;

    let surface = UiSurface::Offscreen {
        width: size[0] as f32,
        height: size[1] as f32,
        scale_factor: 1.0,
    };

    let mut snap = |app: &mut Showcase, name: &str| -> Result<()> {
        app.advance(surface, Duration::from_millis(16))?;
        let path = out_dir.join(name);
        gpu.render_to_png(app, size, 1.0, &path)?;
        eprintln!(
            "Captured {} ({})",
            path.display(),
            frame_summary(gpu.frame_stats())
        );
        Ok(())
    };

    if compact {
        app.enter_main_menu_settled();
        snap(&mut app, "three-kingdoms-menu.png")?;
        app.open_subscreen(0);
        return snap(&mut app, "three-kingdoms-equipment.png");
    }

    // 1. Overworld map
    app.enter_overworld();
    snap(&mut app, "01_overworld.png")?;

    // 2. Opening F2 windup + callout
    app.start_opening();
    for _ in 0..16 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "02_opening_f2_windup.png")?;

    // 3. Opening F4 glass shatter impact!
    for _ in 0..12 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "03_opening_f4_shatter.png")?;

    // 4. Settled P5R v5 Main Menu — Zhao Yun [01 兵装]
    app.enter_main_menu_settled();
    snap(&mut app, "04_main_menu_zhao_yun.png")?;

    // 5. Settled P5R v5 Main Menu — Zhao Yun [02 战法]
    app.select_menu(1);
    for _ in 0..24 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "05_main_menu_sel2_skills.png")?;

    // 6. Hero switch — Lu Bu Main Menu
    app.select_hero(1);
    for _ in 0..24 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    snap(&mut app, "06_main_menu_lu_bu.png")?;

    // 7. Sub-screen 01 兵装 (Zhao Yun)
    app.select_hero(0);
    for _ in 0..20 {
        app.advance(surface, Duration::from_millis(16))?;
    }
    app.open_subscreen(0);
    snap(&mut app, "07_subscreen_equipment.png")?;

    // 8. Sub-screen 02 战法 + live slash burst
    app.open_subscreen(1);
    app.skill_burst_t = 0.42;
    snap(&mut app, "08_subscreen_skills_burst.png")?;

    // 9. Sub-screen 04 武将 (Zhuge Liang dossier)
    app.select_hero(2);
    app.open_subscreen(3);
    snap(&mut app, "09_subscreen_status_zhuge.png")?;

    Ok(())
}

/// Captures a deterministic real-time GPU animation reel (numbered PNGs + `delays.txt`)
/// directly from Fret's Metal/Vulkan renderer for assembling crisp README showcase GIFs.
pub fn capture_headless_reel(out_dir: &Path) -> Result<()> {
    std::fs::create_dir_all(out_dir)?;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: None,
        force_fallback_adapter: false,
        ..Default::default()
    }))?;
    let mut app = Showcase::new()?;
    let mut gpu = Gpu::new(&adapter, wgpu::TextureFormat::Rgba8UnormSrgb, &app)?;

    let surface = UiSurface::Offscreen {
        width: SIZE[0] as f32,
        height: SIZE[1] as f32,
        scale_factor: 1.0,
    };

    let mut frame_idx = 0usize;
    let mut delays = String::new();
    let mut record = |app: &mut Showcase, dt_ms: u64, delay_ms: u64| -> Result<()> {
        app.advance(surface, Duration::from_millis(dt_ms))?;
        let name = format!("f{:03}.png", frame_idx);
        let path = out_dir.join(&name);
        gpu.render_to_png(app, SIZE, 1.0, &path)?;
        delays.push_str(&format!("{name} {delay_ms}\n"));
        frame_idx += 1;
        Ok(())
    };

    // Beat 1: Overworld tactical map pulsing beacon (6 frames)
    app.enter_overworld();
    for _ in 0..6 {
        record(&mut app, 64, 70)?;
    }

    // Beat 2: Zhao Yun 4-frame P5R opening (curtain -> windup -> lunge -> glass shatter -> menu slide-in)
    app.start_opening();
    for i in 0..28 {
        let delay = if (16..=20).contains(&i) { 75 } else { 55 };
        record(&mut app, 32, delay)?;
    }
    // Brief settle hold on Main Menu [01 兵装]
    for _ in 0..8 {
        record(&mut app, 48, 80)?;
    }

    // Beat 3: Spring-overshoot menu switch [01 兵装] -> [02 战法]
    app.select_menu(1);
    for i in 0..12 {
        record(&mut app, 32, if i < 6 { 50 } else { 85 })?;
    }

    // Beat 4: Hero swap Zhao Yun -> Lu Bu
    app.select_hero(1);
    for i in 0..10 {
        record(&mut app, 32, if i < 5 { 55 } else { 95 })?;
    }

    // Beat 5: Enter Equipment (Zhao Yun) -> Skills Burst -> Status (Zhuge Liang)
    app.select_hero(0);
    for _ in 0..6 {
        app.advance(surface, Duration::from_millis(32))?;
    }
    app.open_subscreen(0);
    for _ in 0..6 {
        record(&mut app, 48, 120)?;
    }
    app.open_subscreen(1);
    app.skill_burst_t = 0.05;
    for i in 0..10 {
        record(&mut app, 40, if i < 6 { 55 } else { 95 })?;
    }
    app.select_hero(2);
    app.open_subscreen(3);
    for _ in 0..8 {
        record(&mut app, 48, 130)?;
    }

    std::fs::write(out_dir.join("delays.txt"), delays)?;
    eprintln!(
        "Captured {} reel frames to {} (last frame: {})",
        frame_idx,
        out_dir.display(),
        frame_summary(gpu.frame_stats()),
    );
    Ok(())
}

fn frame_summary(stats: fret_wgpu::FrameStats) -> String {
    format!(
        "UI: {} viewport pixels, {} shaded pixels, {:.2}× overdraw, {} pass pixels, {} estimated peak VRAM bytes",
        stats.viewport_pixels,
        stats.estimated_shaded_pixels,
        stats.estimated_overdraw(),
        stats.pass_pixel_traffic,
        stats.peak_vram_estimate_bytes,
    )
}

pub fn run() -> Result<()> {
    custom_pass_host::run(|| Ok(MenuScene(Showcase::new()?)))
}

struct MenuScene(Showcase);

impl CustomPassScene for MenuScene {
    type Gpu = Gpu;

    fn spec(&self) -> WindowSpec {
        WindowSpec {
            title: "三国志 · 军议 — Fret P5R Showcase",
            size: SIZE,
            min_size: [960, 540],
            validation_error: "invalid Three Kingdoms surface",
        }
    }

    fn new_gpu(&self, adapter: &wgpu::Adapter, format: wgpu::TextureFormat) -> Result<Self::Gpu> {
        Gpu::new(adapter, format, &self.0)
    }

    fn gpu_device(gpu: &Self::Gpu) -> &wgpu::Device {
        &gpu.device
    }

    fn gpu_queue(gpu: &Self::Gpu) -> &wgpu::Queue {
        &gpu.queue
    }

    fn tree_mut(&mut self) -> &mut UiTree {
        &mut self.0.tree
    }

    fn a11y_parts(&mut self) -> (&UiTree, NodeId, &mut TextLayoutCache) {
        let root = self.0.root();
        (&self.0.tree, root, &mut self.0.text)
    }

    fn dispatch(&mut self, event: InputEvent) -> Result<InputResponse> {
        self.0.dispatch(event)
    }

    fn accessibility_action(
        &mut self,
        a11y: &Accessibility,
        request: accesskit::ActionRequest,
    ) -> Result<()> {
        self.0.accessibility_action(a11y, request)
    }

    fn wake_demand(&self) -> WakeDemand {
        self.0.wake_demand()
    }

    fn frame_monotonic_ns(&self) -> u64 {
        self.0.tree.frame_monotonic_ns()
    }

    fn advance(&mut self, surface: UiSurface, dt: Duration) -> Result<()> {
        self.0.advance(surface, dt)
    }

    fn draw(
        &mut self,
        gpu: &mut Self::Gpu,
        target: &wgpu::Texture,
        surface: UiSurface,
    ) -> Result<()> {
        gpu.draw(
            &self.0,
            &target.create_view(&wgpu::TextureViewDescriptor {
                label: Some("fret.three_kingdoms_menu.surface_view"),
                ..Default::default()
            }),
            surface,
        )?;
        Ok(())
    }
}
