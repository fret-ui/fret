# Embedded Linux with `fret-cpu`

Run Fret directly on Linux DRM/KMS dumb buffers or `/dev/fb0` without X11, Wayland, `winit`,
`wgpu`, or `naga`. The software stack rasterizes retained draw lists in pure Rust into
caller-owned `XRGB8888` pixels and repaints only logical damage rectangles.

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

Linux DRM dumb buffers (`DRM_FORMAT_XRGB8888`) and 32-bpp `/dev/fb0` mappings use native-endian
`0x00RRGGBB` words. Wrap the mapped buffer directly with `CpuTarget::from_xrgb32` (zero intermediate
copy; `stride_pixels` is `pitch_bytes / 4`).

`UiSession::step_bundle` tracks logical damage automatically and reports it on
`SurfaceFrameResult::damage()` (and `UiSession::damage()`):

- First frame or viewport/modeset change: `DamageRegion::FULL`
- Idle frame with no visual changes: `DamageRegion::EMPTY` (skip presentation and sleep)
- Incremental update: conservative union of up to `DamageRegion::MAX_RECTS` logical dirty rects

Combine the frame's damage with `DamageHistory<N>` using the target buffer's age (`0` for a fresh
or resized buffer, `1` for single-buffered `/dev/fb0`, `2` for alternating double-buffered DRM
dumb buffers), then pass the physical dirty rects to `DRM_IOCTL_MODE_DIRTYFB` when supported:

```rust,ignore
use fret::prelude::{
    CpuTarget, DamageRegion, SurfaceFrameInput, ViewportMetrics,
};

let input = SurfaceFrameInput::new(
    mount.root(),
    ViewportMetrics::new([width as f32 / scale, height as f32 / scale]),
    scale,
    dt_seconds,
);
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
    present_and_mark_dirty(region, stats.pixels_touched);
    history.record(frame.damage());
}
```

### Fast-path pixel scrolling (`scroll_pixels`)

For whole-pixel translations of an opaque scrollable viewport without stationary overlays or
backdrop blur, shift the already-rasterized pixels in place with `fret::prelude::scroll_pixels`
and repaint only the newly exposed strip returned as a `DamageRegion`:

```rust,ignore
use fret::prelude::{CpuTarget, Rect, scroll_pixels};

let mut target = CpuTarget::from_xrgb32(backbuffer_u32, width, height, pitch_bytes / 4, scale);
let exposed = scroll_pixels(&mut target, scroll_viewport_logical_rect, [0.0, -delta_y]);
let mut damage = frame.damage();
damage.merge(exposed);
renderer.render(ui.draw_list(), target, damage, ui.text())?;
```

If stationary chrome overlaps the scrolled rectangle or the buffer was swapped (age > 1),
merge the overlapping chrome bounds or fall back to `history.damage_for_age(frame.damage(), age)`.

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
        stroke: KeyStroke::new(KeyCode::Enter, Modifiers::NONE),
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

Use `SurfaceFrameResult::wake()` (`WakeDemand`) to drive `epoll` / `timerfd` without busy-polling:

| `frame.wake()` | Event loop action |
| --- | --- |
| `WakeDemand::Parked` | Block indefinitely in `epoll_wait` on `evdev` and device IPC descriptors (0% CPU). |
| `WakeDemand::OneShotDeadline { deadline_ns }` | Arm `timerfd` (`CLOCK_MONOTONIC`) for `deadline_ns` and block in `epoll_wait`. |
| `WakeDemand::ContinuousFrame` | Pace the next step to display vblank / DRM page-flip completion. |
