//! Minimal hostless `UiSession` + incremental CPU rasterization loop (zero windowing dependency).
//!
//! Designed for game engines, embedded Linux framebuffers, and custom renderers integrating Fret
//! via `fret::prelude::UiSession`, `DamageRegion`, and `DamageHistory`.
//!
//! Run with:
//! `cargo run -p fret --features "base,cpu,source" --example hostless_session`
#![forbid(unsafe_code)]

use std::error::Error;

use fret::{
    core::{PointerButton, PointerId, input::PointerPhase},
    cpu::CpuFrameStats,
    prelude::{
        CpuPixelFormat, CpuTarget, CpuUiRenderer, DamageHistory, DamageRegion, FretBundle,
        SurfaceFrameInput, UiSession, ViewportMetrics,
    },
};

const CARD_FRET: &str = r##"@fret(1)
tokens HudTokens {
    canvas: Color = #09090B
    surface: Color = #18181B
    border: Color = #27272A
    armed_surface: Color = #064E3B
    armed_border: Color = #10B981
    dot_idle: Color = #52525B
    dot_armed: Color = #34D399
    bar_idle: Color = #3F3F46
    bar_armed: Color = #10B981
    radius_card: Length = 8dp
    radius_pill: Length = 7dp
    radius_bar: Length = 4dp
}

component ShieldToggle(armed: Bool) wraps headless::Button {
    event activate()
    row(
        w: .fill,
        h: 44dp,
        pad_x: 14dp,
        radius: $HudTokens.radius_card,
        align_x: .space_between,
        align_y: .center,
        a11y_label: "Toggle shield",
        bg: armed ? $HudTokens.armed_surface : $HudTokens.surface,
        border: { width: 1px, color: armed ? $HudTokens.armed_border : $HudTokens.border },
    ) {
        on press => emit self::activate()
        frame(
            w: 14dp,
            h: 14dp,
            radius: $HudTokens.radius_pill,
            bg: armed ? $HudTokens.dot_armed : $HudTokens.dot_idle,
        )
        frame(
            w: armed ? 72% : 28%,
            h: 8dp,
            radius: $HudTokens.radius_bar,
            bg: armed ? $HudTokens.bar_armed : $HudTokens.bar_idle,
        )
    }
}

export component ShieldCard() {
    state armed: Bool = false

    col(w: 100%, h: 100%, pad: 16dp, gap: 12dp, bg: $HudTokens.canvas) {
        ShieldToggle &shield(armed: armed) {
            on activate => set armed = !armed
        }
    }
}
"##;

struct LoopSummary {
    draw_cmds: usize,
    changed_pixels: usize,
    idle_pixels_touched: usize,
    toggle_pixels_touched: usize,
    toggle_damage: DamageRegion,
}

fn present_damage(
    renderer: &mut CpuUiRenderer,
    ui: &UiSession,
    pixels: &mut [u8],
    width: u32,
    height: u32,
    damage: DamageRegion,
) -> Result<CpuFrameStats, Box<dyn Error>> {
    let stats = renderer.render(
        ui.draw_list(),
        CpuTarget::new(
            pixels,
            width,
            height,
            (width * 4) as usize,
            CpuPixelFormat::Rgba8Srgb,
            1.0,
        ),
        damage,
        ui.text(),
    )?;
    Ok(stats)
}

fn run_loop() -> Result<LoopSummary, Box<dyn Error>> {
    let (width, height) = (240u32, 76u32);
    let bundle = FretBundle::compile_single_module(CARD_FRET)?;
    let mut ui = UiSession::new();
    let mut mount = ui.mount_bundle(&bundle, "ShieldCard", Default::default())?;
    let mut renderer = CpuUiRenderer::new();
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    let mut history = DamageHistory::<2>::new();

    let input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([width as f32, height as f32]),
        1.0,
        1.0 / 60.0,
    );

    // Frame 1: first presentation uses buffer age 0 (uninitialized -> full repaint).
    let first = ui.step_bundle(&mut mount, input)?;
    let first_damage = history.damage_for_age(first.damage(), 0);
    present_damage(&mut renderer, &ui, &mut pixels, width, height, first_damage)?;
    history.record(first.damage());
    let idle_pixels = pixels.clone();

    // Frame 2: idle frame produces empty damage and touches zero pixels.
    let idle = ui.step_bundle(&mut mount, input)?;
    let idle_damage = history.damage_for_age(idle.damage(), 1);
    let idle_stats = present_damage(&mut renderer, &ui, &mut pixels, width, height, idle_damage)?;
    history.record(idle.damage());

    // Frame 3: dispatch a synthetic click onto `&shield` and repaint only the damaged card.
    let bounds = ui
        .tree()
        .bounds(mount.named_node("shield").unwrap())
        .unwrap();
    let center = [
        bounds.x + bounds.width * 0.5,
        bounds.y + bounds.height * 0.5,
    ];
    ui.dispatch(
        mount.root(),
        PointerPhase::Down(PointerButton::Primary).at(PointerId::Mouse, center),
        Default::default(),
    );
    ui.dispatch(
        mount.root(),
        PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, center),
        Default::default(),
    );
    ui.publish_bundle(&mut mount)?;
    let toggled = ui.step_bundle(&mut mount, input)?;
    let toggle_damage = history.damage_for_age(toggled.damage(), 1);
    let toggle_stats = present_damage(
        &mut renderer,
        &ui,
        &mut pixels,
        width,
        height,
        toggle_damage,
    )?;
    history.record(toggled.damage());

    let changed_pixels = idle_pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(pixels.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    let draw_cmds = ui.draw_list().commands().len();
    ui.unmount_bundle(mount)?;
    Ok(LoopSummary {
        draw_cmds,
        changed_pixels,
        idle_pixels_touched: idle_stats.pixels_touched,
        toggle_pixels_touched: toggle_stats.pixels_touched,
        toggle_damage,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let summary = run_loop()?;
    println!(
        "hostless_session: draw_cmds={} changed_pixels={} idle_touched={} toggle_touched={} damage_rects={} damage_area={:.1}",
        summary.draw_cmds,
        summary.changed_pixels,
        summary.idle_pixels_touched,
        summary.toggle_pixels_touched,
        summary.toggle_damage.iter().len(),
        summary.toggle_damage.area()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostless_session_toggles_and_updates_raster_pixels() {
        let summary = run_loop().unwrap();
        assert!(summary.draw_cmds > 0);
        assert_eq!(summary.idle_pixels_touched, 0);
        assert!(!summary.toggle_damage.is_empty());
        assert!(!summary.toggle_damage.is_full());
        assert!(summary.toggle_pixels_touched > 0);
        assert!(
            summary.toggle_pixels_touched < 240 * 76,
            "expected incremental toggle repaint to touch fewer pixels than full frame, got {}",
            summary.toggle_pixels_touched
        );
        assert!(
            summary.changed_pixels > 500,
            "expected toggled shield card to repaint pixels, got {}",
            summary.changed_pixels
        );
    }
}
