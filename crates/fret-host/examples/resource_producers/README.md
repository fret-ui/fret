# Resource producers

Run from the repository root with a native wgpu adapter. The demo renders offscreen and exits. Append a new PNG filename after the argument separator to save the final frame.

```sh
cargo run -p fret-host --example resource_producers
cargo test -p fret-host --example resource_producers
```

[The scene](scene.fret) owns geometry and the red banner fallback. [The host](mod.rs) binds the engine URIs once, then publishes texture resolutions through the same store. [The producer](producer.rs) registers a texture before the store sees its ID.

| Resource | What to watch |
| --- | --- |
| `asset://ui/badge` | Negotiate BC7, ASTC 4×4 or RGBA using enabled device features. The small page uses procedurally encoded solid blocks. |
| `ninepatch://ui/panel` | Reuse the badge page and stretch the center between four fixed caps. |
| `scene://preview` and `rt://preview` | Both viewports sample one offscreen pass. Double its resolution, publish the replacement and retire the old ID without relayout. |
| `asset://events/banner` | Consume worker results out of order, discard stale generations before upload, simulate an outage and retry. The authored fallback covers both loading and error. |

The two blue rectangles are the same camera clear pass. Replace that pass with your scene draw calls. The tests use deterministic texture IDs and require no adapter.
