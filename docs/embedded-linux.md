# Embedded Linux with `fret-cpu`

Run Fret directly on Linux DRM/KMS dumb buffers or `/dev/fb0` without X11, Wayland, `winit`,
`wgpu`, or `naga`. The software stack rasterizes retained draw lists in pure Rust into
caller-owned pixel buffers and repaints only logical damage rectangles.

[Engine integration](engine-integration.md) | [Package & Binary ABI](fret-pkg-abi-spec.md) | [Hostless CPU example](../crates/fret/examples/hostless_session.rs) | [fret-cpu README](../crates/fret-cpu/README.md)

## 1. Minimal Cargo features

Disable default features and enable only the hostless runtime and software rasterizer:

```toml
[dependencies]
fret = { version = "0.1", default-features = false, features = ["core", "render", "data", "base", "cpu"] }
```

This configuration excludes `wgpu`, `naga`, `winit`, `softbuffer`, `accesskit`, the `.fret`
compiler, OS font discovery (`system-fonts`), and dictionary segmentation (`complex-scripts`).
Add `complex-scripts` only if your appliance renders CJK or Southeast Asian line breaking,
and embed your exact product font bytes via `TextLayoutCache::register_font_bytes`.

## 2. Load precompiled `.fretb` bundles

Compile `.fret` packages ahead of time on your build host with `fret build` and ship verified
`.fretb` binaries on the device:

```rust,ignore
use fret::prelude::{
    CpuUiRenderer, DamageHistory, FretBundle, MountProfile, UiSession,
};

let mut ui = UiSession::new();
ui.text_mut().register_font_bytes(include_bytes!("../assets/ui-regular.ttf"));

let profile = MountProfile::default();
let bundle = FretBundle::from_fretb(include_bytes!("../assets/panel.fretb"), &profile)?;
let mut mount = ui.mount_bundle(&bundle, "Panel", Default::default())?;

let mut renderer = CpuUiRenderer::new();
renderer.set_auto_threads(); // optional: up to 4 reusable worker threads for large repaints
let mut history = DamageHistory::<2>::new(); // tracks double-buffered DRM dumb buffers
```

## 3. Direct DRM/KMS & FBDev `Xrgb8888` rendering with incremental damage

`DRM_FORMAT_XRGB8888` stores little-endian `0x00RRGGBB` words (`[B, G, R, X]` in memory).
On little-endian Linux targets (`x86_64`, `aarch64`, `armv7`, `riscv64`), wrap the mapped dumb
buffer directly with `CpuTarget::from_xrgb32` (zero intermediate copy; `stride_pixels` is
`pitch_bytes / 4`). On big-endian targets, or when `/dev/fb0` reports byte-ordered `BGRX`
bitfields in `fb_var_screeninfo`, verify `fb_fix_screeninfo.line_length` and wrap the byte slice
with `CpuTarget::new(..., CpuPixelFormat::Bgrx8Srgb, ...)`.

`UiSession::step_bundle` tracks logical damage automatically and reports it on
`SurfaceFrameResult::damage()` (and `UiSession::damage()`):

- First frame or viewport/modeset change: `DamageRegion::FULL`
- Idle frame with no visual changes: `DamageRegion::EMPTY`
- Incremental update: conservative union of up to `DamageRegion::MAX_RECTS` logical dirty rects

Combine the frame's damage with `DamageHistory<N>` using the target buffer's age (`0` for a fresh
or resized buffer, `1` for single-buffered `/dev/fb0`, `2` for alternating double-buffered DRM
dumb buffers). Note that with double buffering (`buffer_age == 2`), an idle frame whose own
`frame.damage()` is empty may still need one catch-up repaint if the preceding frame changed the
front buffer—`history.damage_for_age(frame.damage(), buffer_age)` computes that exact catch-up
region automatically:

```rust,ignore
use fret::core::FrameClockSample;
use fret::prelude::{
    CpuTarget, DamageRegion, Rect, SurfaceFrameInput, ViewportMetrics,
};

let logical_size = [width as f32 / scale, height as f32 / scale];
let input = SurfaceFrameInput::new(
    mount.root(),
    ViewportMetrics::new(logical_size),
    scale,
    dt_seconds,
)
.with_clock(FrameClockSample {
    frame_epoch,
    dt_seconds,
    monotonic_ns, // sampled from CLOCK_MONOTONIC
});
let frame = ui.step_bundle(&mut mount, input)?;

// On modeset or buffer reallocation, call history.clear() and pass buffer_age = 0.
let region = history.damage_for_age(frame.damage(), buffer_age);
if !region.is_empty() {
    let target = CpuTarget::from_xrgb32(
        backbuffer_u32, // mmap'd DRM dumb buffer or /dev/fb0 slice
        width,
        height,
        pitch_bytes / 4,
        scale,
    );
    let stats = renderer.render(ui.draw_list(), target, region, ui.text())?;

    // Expand DamageRegion::FULL and round outward to physical pixels for DRM_IOCTL_MODE_DIRTYFB.
    let logical_bounds = Rect::new(0.0, 0.0, logical_size[0], logical_size[1]);
    let physical_clips: Vec<[u32; 4]> = region
        .clip_to_bounds(logical_bounds)
        .iter()
        .map(|rect| {
            let x0 = (rect.x * scale).floor().clamp(0.0, width as f32) as u32;
            let y0 = (rect.y * scale).floor().clamp(0.0, height as f32) as u32;
            let x1 = ((rect.x + rect.width) * scale).ceil().clamp(0.0, width as f32) as u32;
            let y1 = ((rect.y + rect.height) * scale).ceil().clamp(0.0, height as f32) as u32;
            [x0, y0, x1, y1]
        })
        .filter(|&[x0, y0, x1, y1]| x1 > x0 && y1 > y0)
        .collect();

    present_and_dirtyfb(&physical_clips, stats.pixels_touched);
    history.record(frame.damage());
}
```

### Fast-path pixel scrolling (`scroll_pixels`)

`scroll_pixels` shifts an outward-rounded logical rectangle in place by an integer physical pixel
delta `[dx_px, dy_px]: [i32; 2]` and returns `Result<DamageRegion, CpuRenderError>` containing
only the newly exposed strip.

Use `scroll_pixels` only when **all** of these preconditions hold:

1. `buffer_age == 1` (the target buffer already holds the immediately preceding presented frame).
2. The scroll offset moved by an exact integer number of physical pixels.
3. No stationary overlays, fixed headers/footers, or backdrop filters overlap the scrolled region.

When any precondition fails (for example, `buffer_age != 1` or overlapping HUD chrome), skip
`scroll_pixels` and repaint normally via `history.damage_for_age(frame.damage(), buffer_age)`.
On an eligible scroll-only frame, pass the returned `exposed` strip (merged with any independent
damage outside the scrolled viewport, not the full scrolled container's damage) to `render`:

```rust,ignore
use fret::prelude::{CpuTarget, DamageRegion, Rect, scroll_pixels};

if buffer_age == 1 && scroll_only_update && delta_y_px != 0 {
    let mut target = CpuTarget::from_xrgb32(backbuffer_u32, width, height, pitch_bytes / 4, scale);
    let exposed: DamageRegion =
        scroll_pixels(&mut target, scroll_viewport_logical_rect, [0, -delta_y_px])?;
    renderer.render(ui.draw_list(), target, exposed, ui.text())?;
    history.record(frame.damage());
}
```

## 4. `evdev` input injection and zero-CPU idle sleep

Translate Linux `evdev` touch (`ABS_MT_*`), pointer, and keyboard events into `fret::core` input
samples, dispatch them against `mount.root()`, then publish authored state handlers before stepping:

```rust,ignore
use fret::core::{
    InputEvent, KeyCode, KeyStroke, Modifiers, PointerButton, PointerId,
    input::PointerPhase,
};

// Multi-touch slot from evdev (ABS_MT_TRACKING_ID -> slot_id)
ui.dispatch(
    mount.root(),
    PointerPhase::Down(PointerButton::Primary).at(PointerId::Touch(slot_id), [x_logical, y_logical]),
    Default::default(),
);

// Hardware key press (e.g. rotary encoder button or keypad)
ui.dispatch(
    mount.root(),
    InputEvent::KeyDown {
        stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
        repeat: false,
    },
    Default::default(),
);

// Settle authored `on ... => set ...` handlers and drain host actions
let batch = ui.publish_bundle(&mut mount)?;
for action in batch.into_actions() {
    handle_device_action(action);
}
```

`SurfaceFrameResult::wake()` (`WakeDemand`) governs event-loop sleep, independently of
`frame.damage()` (which governs pixel repainting). Inject `CLOCK_MONOTONIC` nanoseconds and a
monotonically increasing `frame_epoch` via `SurfaceFrameInput::with_clock` (shown above) so
`OneShotDeadline { deadline_ns }` is directly in `CLOCK_MONOTONIC` nanoseconds for
`timerfd_settime(..., TFD_TIMER_ABSTIME, ...)` (or compute `deadline_ns.saturating_sub(now_ns)`
for a relative timeout):

| `frame.wake()` | Event loop action |
| --- | --- |
| `WakeDemand::Parked` | Block indefinitely in `epoll_wait` on `evdev` and device IPC descriptors (0% CPU). |
| `WakeDemand::OneShotDeadline { deadline_ns }` | Arm `timerfd` (`CLOCK_MONOTONIC`, `TFD_TIMER_ABSTIME`) for `deadline_ns` and block in `epoll_wait`. |
| `WakeDemand::ContinuousFrame` | Pace the next step to display vblank / DRM page-flip completion. |
