# fret-wgpu

`fret-wgpu` renders Fret draw lists inside an application's existing `wgpu` pipeline. It does not create windows, own an event loop, or acquire swapchain textures.

1. Create a `WgpuUiRenderer` with your device and its originating adapter. Use `required_features` and `required_limits` when requesting the device, and query `capabilities` for optional rendering support.
2. Prepare the list for the target format, depth, and sample count. If the list uses isolated groups or backdrop effects, encode `prepare_layers` before opening the caller's render pass.
3. Wrap the caller's pass in `UiRenderPass`. Use `render_screen` for overlays and offscreen UI, or `render_with_projection` for world-space UI. The application still owns the encoder, submission, and presentation.

Use `PrepareConfig` with `prepare_with` (queue), `prepare_staged` (belt), or `prepare_ring`
(ring) to combine a font resolver, scroll offsets, an exact attachment extent, and a profiler.
Pass `InstanceUpload::new(queue, encoder, belt)` to `prepare_staged` or
`FrameRingUpload::new(encoder, ring)` to `prepare_ring`.
Read `batch_trace()` on the pass state or pending upload token to inspect draw boundaries.
Pass a `LayerPrepassConfig` to `prepare_layers_with` or `prepare_layers_ring` to customize
backdrop capture.

For backdrop blur, use a full physical attachment and prepare the surface at that extent. To
blur a pane inside a larger attachment, copy or render the pane's scene into a separate target
of the pane's size. Record the backdrop and UI with that target's zero-origin viewport, then
composite the result into the larger attachment at the pane's offset. With a full viewport and
a narrower scissor, pass the same physical scissor to `LayerPrepassConfig::with_scissor` and
`UiRenderPass::with_scissor`. Use `with_viewport_and_scissor` to set both explicitly.

To capture live root slots, pass a replay-safe callback to `LayerPrepassConfig::with_slots`
and `render_screen_with_slots`. Only slots preceding a reader of the root scene are
replayed. Use `slot.target()` to select the pipeline and `slot.backdrop_prefix()`
to suppress presentation side effects. Prefix passes are depthless and single-sampled;
slots retain the same effective rectangular scissor as in the main pass.

For caller-owned staging, open a `StagingRing` frame, call `prepare_with_ring`, finish
the ring on the upload encoder, and verify submission with `submit_checked` before calling
`confirm_submitted` on upload and layer-prepass tokens. A `SubmissionReceipt` from raw
`Queue::submit` alone does not prove acceptance. On rejection, abort the tokens so the next
preparation retries their uploads.
If preparation is abandoned, discard the encoder before calling `abort_unsubmitted` on the ring.
Use `stage_view_with_ring` when switching projections or viewports. Its extra view replaces the
previous one; recorded work retains its uniform range until completion. Use
`prepare_layers_with_ring` for encoder-ordered backdrop uniforms.

The warm staging and 10k-quad prepare tests run real copies and remaps on the wgpu
NOOP backend. They compare the same buffers and copy range against raw wgpu and
measure no extra allocations in `fret-wgpu`. An empty encoder measured 5,712 B
across 9 allocations, versus 7,968 B across 24 with one copy and remap in the
Windows wgpu 30.0.2 test build. The latter includes wgpu's boxed map callback;
these backend totals are measurements, not API guarantees.

For non-blocking readback, enqueue a copy with `AsyncReadbackQueue` and confirm or reject its
ticket after checking submission. `ready_count` and `try_take` do not drive GPU callbacks.
`StagingRing::recall` and `AsyncReadbackQueue::poll_ready` drive `Device::poll(Poll)` callbacks
on the calling thread. With host-managed polling, use `reclaim_completed` on the ring and
notify both objects with `mark_device_lost` when loss is observed. Device identity checks are
best-effort within one `wgpu::Instance`; callers must ensure that resources share provenance.

Glyph pages use coldest-first eviction with a four-page maximum per preparation.
Preparation skips glyphs that cannot fit after all permitted evictions and keeps the
rest of the frame drawable. Check `has_deferred_glyphs()` for retryable work and
`has_budget_dropped_glyphs()` independently for omissions. Retryable pressure takes
priority until that work completes. `GlyphAtlasPressure::BudgetExhausted` alone
needs no automatic retry. Increase the budget, release unused pages, clear the atlas,
or reduce demand before trying again. Hosts can limit evictions with
`GpuAdmissionLimits`. Private text uses an isolated atlas and a separate budget.
Public glyph counts, evictions, deferrals and drops exclude private text.

External texture registration and replacement return a `Result`. Supply a live single-sample,
filterable 2D view with `TEXTURE_BINDING` usage from the renderer's wgpu device and instance.
`wgpu` 31.0.1 exposes backing texture metadata through `TextureView::texture()`. The caller
must establish instance provenance, since native resource IDs are local to each instance.
`ExternalTextureDesc::from_texture` and `from_texture_view` create views inside registration's
error scopes. Use `from_texture_view` to specify a custom view that yields encoded sRGB samples.
For hardware-decoding sRGB views, use `ColorTransfer::Linear`. Browser WebGPU callers await
`register_external_texture_async` or `update_external_texture_async`. For a texture transaction,
stage each change, submit only after successful staging and recording, and acknowledge the
submission with `submitted`. Discard the encoder on a staging error. The registry restores the
last published bindings and their leases.

Enable `vello` for the optional vector prepass. While `vello_gpu 0.5.0` awaits upstream
`wgpu 31` support (`linebender/vello#2136`), external workspaces enabling the optional `vello`
feature must carry the temporary `[patch.crates-io]` override from the root `Cargo.toml`. See the
[engine integration guide](https://github.com/fret-ui/fret/blob/main/docs/engine-integration.md)
for texture registration, pass setup, and depth conventions.

Licensed under either MIT or Apache-2.0, at your option.
