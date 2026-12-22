# Engineering a Fret application

Use this guide when you own the Rust application, game loop or editor that presents Fret.
For individual DSL decisions, use the [authoring sheet](../.agents/skills/fret-authoring/references/best-practices.md).
Pin the CLI, registries and runtime together. Keep an input replay and a representative frame
for each surface you ship.

## 1. Choose the integration path

| Starting point | What you own | First experiment |
| --- | --- | --- |
| [Settings starter](../examples/settings-starter/README.md) | Document values and host actions | Toggle Show details by pointer and Space, then try both CPU and WGPU backends. |
| [Hostless engine](engine-integration.md) | Device, queue, pass, input routing, clock and wake scheduling | Run the [3D sandbox](../crates/fret-wgpu/examples/embedded_3d_sandbox.rs) with `--headless`. Verify occlusion, UI capture and camera input. |
| [egui coexistence](../examples/egui-coexistence/README.md) | Arbitration and attachment compatibility during incremental migration | Prepare both renderers before the shared pass. Replay a drag that crosses UI boundaries and check which system kept capture. |
| [Native editor](../crates/fret-host/examples/editor.rs) | Windows, document sessions and pane policy through `fret-host` | Try [docking](../crates/fret-host/examples/editor/docking.rs), focus transfer and closing a second window with a dirty document. |

For an engine such as nara, keep one `WgpuUiRenderer` per device, a `UiPassState` per
independently prepared target and a persistent logical UI surface per view. Share the
document across windows. Keep focus, capture, scale and IME state local to the presenting
surface. For embedded docking, `LogicalHost` accepts your clock and geometry. Commit its
routing map after presentation so input follows the last frame the user saw.

## 2. Package and author the interface

Put `@fret(1)` first in each module. Keep role, entry, dependencies, exports, fonts,
locales and lint policy in the exact lowercase [`fret.toml`](fret-pkg-abi-spec.md).
Resolve [registry](../registries/README.md) imports through the public facade such as
`@fret_ui/app`. Use `--builtin` for the pinned official packages. Give semantic colors,
density and type sizes explicit `Color` and `Length` tokens, derive `theme ... for`
variants and switch palettes at a lexical `@theme` boundary.

```sh
fret skill export --all --out .agents/skills
fret skill export --all --out .agents/skills --check
fret check --list-lints
fret check --explain dead_press_on_primitive
fret fmt src/main.fret --check
fret check src/main.fret --builtin -D dead_press_on_primitive -D fixed_height_text_leaf
fret bindgen src/main.fret --builtin --out src/bindings.rs
fret bindgen src/main.fret --builtin --out src/bindings.rs --check
```

Use `[workspace.lints]` for the baseline and `[lints]` for package decisions. Raise a
rule to `deny` in CI once its specimens pass. `forbid` prevents later relaxation.
Generate bindings after changing externs or action payloads. Review public parts and
capability masks with `fret semver-check` before updating consumers of a skin.

## 3. Retain the mounted runtime

1. **Mount once.** Allocate `UiTree`, `DataStore`, `BaseRuntime`, text and paint caches
   and `DrawList` for the surface. Seed paths and services before mount. For source,
   compile with `CONTROL_TAGS`, enable `MountOptions::track_changes` and call `attach`.
   For verified binary UI use `FretBundle::mount` with `BundleMountOptions` and
   `BaseRuntime::attach_bundle`. Flush before the first layout.
2. **Dispatch in order.** Feed events with the correct root, device, seat and pointer ID
   to `BaseRuntime::dispatch`. Honor capture and consumption. Forward focus loss even
   when the window stops rendering. Release held game keys when `wants_keyboard` changes.
3. **Publish a coherent frame.** Prefer [`UiSurfaceRuntime`](../crates/fret-base/src/surface.rs)
   for coupled publication and frame work. When driving the lower level APIs, submit
   affected source mounts together to `DataStore::publish_frame`. For mixed or binary
   mounts use `publish_frame_with_bundles`. Flush controller projections with `flush`
   or `flush_bundle` and settle receipts before reading layout, semantics and paint.
   Consume each published action once. A rejected publication retains ingress for retry.
4. **Reload in place.** Validate the candidate before `reload` or `reload_bundle`.
   Keep named handles and loop keys stable. The [Survivor Map](adr/0005-keyed-reconciliation.md)
   matches instance, loop identity and handle, with lexical call sites for anonymous state.
   Compatible drafts, focus, capture and tracks survive. On failure keep the last good
   surface and its resources. Process `MountDelta::sessions_reset` before rebinding and
   retire `removed` instances after successful publication.
5. **Unmount and drop.** Use `BaseRuntime::unmount` or `unmount_bundle` while the tree and
   store still exist. Release subscriptions and GPU registrations before dropping their
   owners. Exercise repeated open/close cycles to catch retained session state.

## 4. Give controls, accessibility and localization one owner each

Use the [cookbook](custom-controls-cookbook.md) to pick a registered tag or a controller
wrapper. A custom button uses `wraps headless::Button` and a single `as export part trigger`.
The trigger owns focus, activation and its accessible label. Mark visual-only chrome
`a11y: .decorative`. Test the accessible action alongside pointer and keyboard input.
After layout, `UiTree::ime_query` provides the candidate rectangle and input purpose.
Respect `InputResponse::accepts_text` and deliver committed text only once.

For controlled edits, bind required `inout!` ports with `<=>`. Forward optional channels
with `<=>?`. Apply a [`TransactionSink`](../crates/fret-core/src/behaviors/edit_session.rs)
batch once per terminal transaction after publication releases its guard. Preview live
changes, commit one undo entry and return canonical receipts. Test veto, retry, delayed
acceptance and Escape against the real document.

Use `t("hud-title")` and pin a canonical Fluent catalog under `[i18n]`. Run
`fret l10n extract examples/sandbox_hud.fret --format json` to inspect IDs and locations.
The [sandbox](../crates/fret-wgpu/examples/embedded_3d_sandbox.rs) supplies its manifest
and catalog in memory. The compiled package name becomes `L10nRequest::domain`.
Install a `Localizer` via `DataStore::set_localizer`, handle the key, optional attribute
and named arguments, and return false for a miss to allow fallback. Change `revision()`
when translations change even within one locale. Test translated copy independently of
layout direction. See [injected localization](adr/0008-injected-localization.md).

## 5. Design layout for content changes

Use `row` and `col` for one axis, `flow` for wrapping, `grid` for aligned tracks,
`grid_lanes` for masonry, `stack` for overlays and `frame` for a single child.
Choose one size per axis. Inside rows use `w: 1fr` for shrinkable labels and explicit
sizes for icons. Bound a scroll viewport on its scrolling axis. Key eager collections
by stable `RowKey` and let `@virtual` adapters provide their own keys.

Keep text intrinsic. Center it in a parent with density tokens for padding and an
elastic height such as `h: clamp(32dp, .fit, 64dp)`. For fixed HUD art, move the slot
height to the parent as in [PlayerHud](../examples/hud.fret). Check `fixed_height_text_leaf`
and `dead_press_on_primitive` before measuring. Exercise 2× font scale with `rem`,
`line_height: 1.4x`, long labels and RTL. Prefer `pad_start` / `pad_end` and keep physical
coordinates in an LTR island. Inspect the actual focus ring through clipping and overlays.
Meet WCAG AA text contrast and 3:1 for meaningful boundaries in high contrast. Give press
an immediate fill and focus an independent stroke. See [craft standards](component-craft-standards.md).

## 6. Budget paint and motion

Keep flat surfaces on the simple quad path. Use `corner_smoothing` for continuous corners,
`text_gradient` for glyphs and `border_gradient` for strokes. Measure shaded area, layer
count and upload volume before repeating these effects in a list. Use `mask: .clip` for
alpha coverage or `mask: .invert` for its complement. Bound the isolated subtree tightly.
`filter_blur` and `drop_shadow` can add intermediate targets and extra passes. Profile
at maximum physical scale and keep optional effects off the common path.

For edge fades, place a bounded scroller and its sibling mask in an isolated stack with
`@scroll_scope`. Keep both edges opaque when `scroll.can_scroll_y` is false. Fade the top
only above zero progress and the bottom only below `scroll.progress_y` of one. Use
`scroll.can_scroll_x` and `scroll.progress_x` horizontally. These reads belong to paint,
composite, transform or material bindings. Null or omitted `scroll_bounce` restores the
defaults. A custom record needs `enabled`, `resistance`, `max_overscroll`, `response` and
`damping`. Test nested scrollers and zero range.

Attach `@flip(duration: 160ms, curve: .ease_out, mode: .redraw)` once on a node outside
`skin`. Omit the key for same-node motion. Use a public constant key for a shared element.
Keep enter, exit, keep, infinite and choreography off the same node. Reduced motion snaps
instantly. Verify the final hit bounds and idle wake state. See the [language rules](fret-language-spec.md).

## 7. Stream generated UI safely

Feed complete UTF-8 chunks to [`StreamingCompiler::push_chunk`](../crates/fret-compiler/src/streaming.rs).
Use `with_context` and `StreamingCompileContext` for a package with dependencies.
Keep only the newest usable snapshot per presentation interval. If `output` is absent
or `progress.used_fallback_snapshot` is true, keep the previous mount. Surface the
attempt diagnostics and safe prefix separately from the displayed revision.

Admit the snapshot under the same limits as a complete binary. Mount the first usable
entry, then call [`BaseRuntime::reload_bundle_streaming`](../crates/fret-base/src/runtime.rs)
with the same bindings and tags. Keep identity stable across chunks. Test a focused editor
and a captured slider while later siblings arrive. At end of input require strict
`finish()` on the original source and a successful final compile before saving or publishing.
A preview with synthesized closing delimiters can still fail this gate.

## 8. Manage assets and resource producers

Inject an `AssetProvider`. Enable the `fret-data` atlas feature for `ResourceMap` and
publish ready atlas and slice metadata via `DataStore::set_texture_resolution` after
registration. Supply a fallback for pending or failed images. For a camera viewport,
render the producer before the UI samples it. Use the [ExternalTexture registry](../crates/fret-wgpu/src/renderer/registry.rs)
through `register_external_texture_handle`, update or mark the handle when the view or
contents change, and unregister it on retirement. Use `set_render_target_resolution`
for host-registered targets. Rebuild device-local registrations after device loss.

For [LiveOps](../crates/fret-data/src/liveops.rs), stage a `LiveOpsPatchManifest` with
`LiveOpsOverlay::prepare` and a `LiveOpsBudget`. Check generation, lengths and digests
before publishing. Use `commit_with` for external producers. Each failed apply must leave
its own entry unchanged. Revert prior successes in reverse order. If rollback fails,
resynchronize the producer and overlay before `acknowledge_recovery`.

## 9. Enforce performance and safety budgets

| Gate | What to measure |
| --- | --- |
| 1 MiB debug stack | Exercise unoptimized compile, mount and layout on a small stack. Bound recursion and move bulky scratch state out of recursive frames. |
| 0 B steady state | Warm font fallback, glyph caches, atlases and reusable lists first. Count allocations separately for idle frames, common updates, reload and growth. |
| `WakeDemand::Parked` | After animation and input settle, stop scheduling frames until new ingress or a host deadline. Log the remaining wake source if redraws continue. |
| `DrawCmd` ≤ 64 B | Keep large payloads in side storage. Check the [shared paint ABI](contracts.md) on CPU and GPU. |
| 10,000 retained nodes | Run [`heap_gate`](../crates/fret-data/tests/heap_gate.rs) before and after layout. Compare tree, store, compiled module and total mount separately. |

Treat every `.fretb` as untrusted. Use `FretBundle::from_fretb` with an appropriate
`MountProfile` and enforce decoded resource budgets. Check the host schema before
activation. Keep a last-good version for rollback. Apply the [package and ABI rules](fret-pkg-abi-spec.md)
to downloadable content and keep secrets out of public effects, traces and captures.

## 10. Test the release candidate

Start with `fret check` and `fret preview src/main.fret --entry Main --builtin --check --backend cpu`.
Give the preview representative data. Treat limited coverage as a reason to add a host
fixture. Assert mounted semantics, clipping, contrast, focus restoration, action payloads
and idle behavior. Replay keyboard, pointer, gamepad, IME and locale switches as applicable.
Compare real GPU goldens and inspect PNG differences before accepting any baseline update.

Run these focused gates from the Fret checkout alongside the [CI matrix](../.github/workflows/ci.yml).

```sh
cargo nextest run --manifest-path kits/Cargo.toml -p fret-cli --test skill_sync
cargo test -p fret-data --features source,hot-reload --test heap_gate
cargo test -p fret-wgpu --test pixel_tests --test pixel_goldens
cargo test -p fret-wgpu --features vello --test vello_layer
cargo check --target wasm32-unknown-unknown -p fret-wgpu --example embedded_3d_sandbox
```

Record the revision, entry, fixture, viewport, scale, locale, preferences and backend
with each capture. A WASM compile checks portability. Replay browser input and inspect
actual WebGPU output before shipping a browser build.
