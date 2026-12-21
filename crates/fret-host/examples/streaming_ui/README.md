# Move Planner

Move Planner draws a relocation and mortgage calculator inline as a simulated
model streams `@fret(1)` tokens. Use **Pause**, **Resume**, and **Restart** to
control playback. The speed button switches between 30 and 60 tokens per
second. Drag the budget, interest rate, or down payment slider while the
city comparisons arrive. The annual totals switch changes the period of the
payment and comfort margin figures.

```sh
cargo run -p fret-host --example streaming_ui
cargo run -p fret-host --example streaming_ui -- --capture <dir>
cargo nextest run -p fret-host --example streaming_ui
```

`StreamingCompiler` compiles successive prefixes of `relocation.fret`. The
host mounts the first verified bundle and applies later snapshots through
`BaseRuntime::reload_bundle_streaming`. Native playback queues tokens to a
background compiler and coalesces queued prefixes, keeping pointer input
independent of compilation time. Tests and capture mode compile every token
synchronously against an injected clock. The calculator keeps its editable
state in Fret. Rust computes 30-year fixed-rate payments using the current
slider drafts, and Fret uses those values to update the metrics during the
drag. The desktop window and the offscreen captures both use native Fret
rendering with wgpu.

Headless replay steps an injected clock and saves three sRGB GPU frames and
a side-by-side contact sheet.

- `01-early-stream.png` shows the mounted calculator as prose arrives.
- `02-mid-stream-dragged.png` shows an active budget drag and the first city comparisons.
- `03-completed.png` shows the full comparison after the stream parks.
- `streaming_ui_sheet.png` combines the three frames.

The test suite also checks background compilation, chrome controls, and minimal
summary-card layout at 320 dp in LTR and RTL with 1× and 2× text. A live budget
drag spans at least 20 distinct streaming publications while preserving its
draft, pointer capture, focus, semantic identity, and recalculated margin.
Completion must park wake demand and produce a balanced GPU DrawList without
missing glyphs.

Inspired by OpenAI Engineering. [How we built Intelligent UI in ChatGPT](https://openai.com/index/how-we-built-intelligent-ui/)
