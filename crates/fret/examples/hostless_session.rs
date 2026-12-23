//! Minimal hostless `UiSession` + CPU rasterization loop (zero windowing dependency).
//!
//! Designed for game engines and custom renderers integrating Fret via `fret::prelude::UiSession`.
//!
//! Run with:
//! `cargo run -p fret --features "base,cpu,source" --example hostless_session`
#![forbid(unsafe_code)]

use std::error::Error;

use fret::{
    core::{PointerButton, PointerId, input::PointerPhase, layout::ViewportMetrics},
    cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer},
    data::{frame::SurfaceFrameInput, runtime::FretBundle},
    prelude::UiSession,
    render::DamageRegion,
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

fn rasterize(
    renderer: &mut CpuUiRenderer,
    ui: &UiSession,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut pixels = vec![0u8; (width * height * 4) as usize];
    renderer.render(
        ui.draw_list(),
        CpuTarget {
            pixels: &mut pixels,
            width,
            height,
            stride: (width * 4) as usize,
            format: CpuPixelFormat::Rgba8Srgb,
            scale_factor: 1.0,
        },
        DamageRegion::FULL,
        ui.text(),
    )?;
    Ok(pixels)
}

fn run_loop() -> Result<(usize, usize), Box<dyn Error>> {
    let (width, height) = (240u32, 76u32);
    let bundle = FretBundle::compile_single_module(CARD_FRET)?;
    let mut ui = UiSession::new();
    let mut mount = ui.mount_bundle(&bundle, "ShieldCard", Default::default())?;
    let mut renderer = CpuUiRenderer::new();

    let input = SurfaceFrameInput::new(
        mount.root(),
        ViewportMetrics::new([width as f32, height as f32]),
        1.0,
        1.0 / 60.0,
    );
    ui.step_bundle(&mut mount, input)?;
    let idle_pixels = rasterize(&mut renderer, &ui, width, height)?;

    // Dispatch a synthetic click onto the retained `&shield` control.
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
    ui.step_bundle(&mut mount, input)?;
    let armed_pixels = rasterize(&mut renderer, &ui, width, height)?;

    let changed_pixels = idle_pixels
        .as_chunks::<4>()
        .0
        .iter()
        .zip(armed_pixels.as_chunks::<4>().0.iter())
        .filter(|(a, b)| a != b)
        .count();
    let draw_cmds = ui.draw_list().commands().len();
    ui.unmount_bundle(mount)?;
    Ok((draw_cmds, changed_pixels))
}

fn main() -> Result<(), Box<dyn Error>> {
    let (draw_cmds, changed_pixels) = run_loop()?;
    println!("hostless_session: draw_cmds={draw_cmds} changed_pixels={changed_pixels}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostless_session_toggles_and_updates_raster_pixels() {
        let (draw_cmds, changed_pixels) = run_loop().unwrap();
        assert!(draw_cmds > 0);
        assert!(
            changed_pixels > 500,
            "expected toggled shield card to repaint pixels, got {changed_pixels}"
        );
    }
}
