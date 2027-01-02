# fret

Use `fret::core` and `fret::render` to build a retained UI with caller-owned
input, time and presentation. The default features enable only those two crates.
Each module re-exports the original crate and preserves type identity.

```toml
[dependencies]
fret = { version = "0.1", features = ["base", "source", "wgpu"] }
```

Enable `data` for compiled assets, `source` for source compilation, and `base`
for headless controls. Forward `complex-scripts`, `system-fonts`, or
`bundled-fonts` for text shaping and font sources in hostless or hosted builds.
Choose `cpu` or `wgpu` for rendering. The `vello` feature
adds vector layers to `wgpu`. Enable `host` for standalone windows with automatic
WGPU + CPU fallback, `host-cpu` for a CPU-only shell (zero `wgpu`/`naga`
dependency), `host-wgpu` for a GPU-only shell, and `host-dev` for file-watched
hot reload and F12 DevTools.

The `a11y`, `canvas`, `compiler`, `devtools`, `driver`, `inspector`, `loader` and
`syntax` features expose their respective modules independently. Set
`default-features = false` to select just the modules you use.

Licensed under either MIT or Apache-2.0 at your option.
