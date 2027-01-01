# fret-cpu

`fret-cpu` draws Fret's `DrawList` into a caller-owned RGBA8, BGRA8 or XRGB8888 image. It runs on native targets and WebAssembly and uses linear premultiplied color in scratch storage. RGBA8 and BGRA8 use straight-alpha sRGB bytes. `CpuTarget::from_xrgb32` takes native `u32` words and a stride in pixels, and composites over black in linear light before writing `0x00RRGGBB`. The `stride()` getter returns bytes for every format.

```rust
use fret_cpu::{CpuPixelFormat, CpuTarget, CpuUiRenderer};
use fret_render::{DamageRegion, DrawList, font_resolver};

let mut renderer = CpuUiRenderer::new();
let list = DrawList::new();
let mut pixels = vec![0; 800 * 600 * 4];
let fonts = font_resolver(|_| None);
let stats = renderer.render(
    &list,
    CpuTarget::new(&mut pixels, 800, 600, 800 * 4, CpuPixelFormat::Rgba8Srgb, 1.0),
    DamageRegion::FULL,
    &fonts,
)?;
assert_eq!(stats.pixels_touched, 800 * 600);
# Ok::<(), fret_cpu::CpuRenderError>(())
```

Use `fret_core::paint::extract_draw_list_with_damage` and pass the same `TextLayoutCache` as the font resolver when rendering a retained surface. Reuse the renderer and pixel allocation. Each call clears and replays only the supplied logical damage, rounded outward to physical pixels. Use `DamageHistory` with the presenter buffer's age and record the frame's own damage after successful presentation. A new buffer or changed clear color, scale, or resource registry needs invalidation by the caller.

The renderer handles decorated quads, transformed clips, outline and color glyphs and vector icons, registered textures, isolated blend groups and color matrices. Backdrop effects replay earlier paint into disposable scratch pixels and use a separable box filter. `BackdropPolicy::TintedFallback` substitutes a caller-selected color. The default execution path is single-threaded and reuses scratch allocations. `set_threads` enables persistent workers for large native updates. `set_auto_threads` opts into up to four available threads. The calling thread prepares the scene and paints one band directly. Workers share the immutable prepared frame, reuse their own scratch and packed output buffers, and copy back only dirty row segments. No worker retains a reference to the caller's draw list, font resolver or target. WebAssembly stays single-threaded.

`CpuFrameStats` reports skipped render slots, non-2D transforms, GPU materials and missing resources. Register CPU pixel data for textures that should be sampled in software. Applications can implement software materials with `CpuMaterialHook`.

For whole-pixel translations of unchanged content, call `scroll_pixels(&mut target, logical_rect, [dx, dy])` before rendering. Pass the returned logical damage to `render` with the translated draw list. Include additional damage for any pixels that depend on screen position, such as fixed overlays, screen-space dithering or stationary backdrop filters.
