# Core Contracts

These contracts describe the behavior visible to a host that compiles, verifies,
mounts, updates, and presents Fret UI. All source, compiler, loader, runtime,
and tooling paths execute one canonical `@fret(1)` / `.fretb` v1 pipeline
for v0.1.0.
[Language specification](fret-language-spec.md) | [Package and binary ABI](fret-pkg-abi-spec.md) | [Arena-IR ADR](adr/0028-arena-ir-compiler-and-query-engine.md) | [DSL & wire ADR](adr/0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md)

## Contract 1: `DrawList` & Hostless `wgpu` Rendering (`fret-render` + `fret-wgpu`)

1. **One paint ABI.** `DrawList` records ordered `DrawCmd` values of at most 64 B.
   `GpuClip` is 112 B, `QuadInstance` is at most 64 B, and `GlyphInstance` is at
   most 48 B. Frame-local side tables store transforms, materials, decoration,
   glyph gradients with their logical text bounds, and `LayerEffect` records.
   `DrawList::clear` preserves capacity. `DrawList::decoration` borrows contiguous
   shadow and gradient-stop storage. Repeated extraction of unchanged decorated
   geometry allocates zero bytes after warmup. `BorderWidths` describes logical
   quad borders and `NineSliceInsets` describes sprite insets.
2. **Indexed paint.** Quad instances carry 32-bit brush and nine-slice indices.
   `PaintPayloadBuffer` resolves immutable templates by `(TemplateId, ThemeContextId)`
   into `GpuGradientPayload` (176 B) and `GpuBgImagePayload` (48 B). `fret-wgpu`
   binds the records as a read-only SSBO and gates uploads on payload changes.
   `fret-cpu` reads equivalent indexed records from the same list. The context key
   separates simultaneous themes. Quad fills, border gradients, and glyph fills
   share evaluation of two to eight gradient stops in their primitive draw.
   `border_gradient` paints the quad's border coverage and `text_gradient`
   paints glyph coverage. Both reuse the gradient storage in a single pass.
   A glyph gradient uses the bounds of the full logical text block across
   lines and shares its atlas with solid text. Text shadows and outlines retain
   their own colors. Color interpolation and compositing use
   finite premultiplied linear RGBA. [Paint storage ABI](fret-pkg-abi-spec.md#34-cpu-rom-templates-0x07-vs-per-frame-multi-theme-gpu-paintpayloadbuffer-ssbo)

   Quad, texture, and clip contours accept finite `corner_smoothing` in `0..=1`.
   Zero selects the original circular arc. Positive values use a superellipse
   with continuous curvature at the straight edges. `0.6` gives a squircle and
   `1.0` gives the maximum smoothing. The CPU and GPU normalize
   the signed distance by its gradient magnitude for analytic antialiasing.
   Padding clips and hit testing use the same corner contour.
3. **Surface coordinates.** `fret_render::SurfaceMapping` maps logical pixels
   (`(0, 0)` at top left) to the physical content rectangle. `UiScalePolicy`
   resolves the mapping and `ViewportMetrics::from(mapping)` takes its layout
   projection. World-space `raster_scale` independently sets text raster density.
   In `SurfaceEnvironment`, `dpi` is the display factor, `scale` maps logical to physical pixels, `hud_scale` controls `dp`, and `font_scale` scales the root font for `rem`.
   `Color` stores linear RGBA with explicit `from_srgb8`, `from_srgb`, and
   `from_linear` constructors. `with_hdr_calibration` sets linear units per SDR
   white and the peak relative to that white (both default to `1.0`).
   `UiPassState::set_surface_calibration` updates that calibration without
   invalidating geometry. An `Rgba16Float` target anchors ordinary UI white to
   the host paper white and uses headroom for highlights. Texture and backdrop
   output use a soft highlight shoulder. Blur uses Karis suppression above SDR
   white and Gaussian weights below it. The host configures presentation and
   output color space. [HDR integration](engine-integration.md#hdr-calibration-and-frame-costs)
4. **Extract, prepare, record.** `WgpuUiRenderer` shares pipelines, textures,
   materials, and public glyph atlas pages on a device. Pipeline keys include
   SDR/HDR formats, MSAA, and standard or Reverse-Z depth comparison. `UiPassState`
   owns per-surface instances, overlap-aware batching, and frame transforms.
   Prepare reuse checks draw list identity and revision, font scope, logical size
   and scale, 2D/3D mode, pass target, and resource revisions. A reuse hit skips
   geometry collection and instance and atlas uploads. The caller owns device
   error callbacks. `DrawList: Send` permits
   double-buffering extraction and prepare with an available `FontResolver`.
   - Wrap the caller pass with `UiRenderPass::new(&mut pass, attachment_size)`.
     Supply its actual physical extent and use `with_scissor` for a narrower host
     scissor. Use `render_screen` for overlays or offscreen surfaces and
     `render_with_projection` for world panels. The camera, world model, pixels per
     unit, gamma, HDR scale, and glyph display transfer policy update uniforms.
     Re-extract text when its world-space raster scale changes.
   - Record visible world panels whenever the caller redraws the 3D attachment.
     Prepared instances replay against the caller's color and depth. Reverse-Z
     uses a `Depth32Float` clear to `0.0` and a `GreaterEqual` pass target.
     A post-upscaler pass uses depth at the output extent.
     [World-space pass recipes](engine-integration.md#reverse-z-and-post-upscaler-world-panels)
5. **Text and icons.** `TextLayoutCache` supplies glyph IDs through `FontResolver`.
   The shared atlas namespaces those IDs by `FontScope`. Manual lists can share
   an explicit namespace from `next_font_namespace()`. Re-extract or advance
   manual revisions after changing the font database. Prepared and recorded
   instances pin pages until their last GPU submission releases them.
   `clear_glyph_atlas()` invalidates the next glyph-bearing prepare. Reprepare
   deferred rasters until the visible set is resident and use `prewarm_glyphs`
   during loading. The atlas reports `deferred_glyph_rasters` and `glyph_evictions`.
   `GlyphRunSource::PrivateText` uses separately bounded residency and telemetry.
   Small upright text uses coverage masks keyed by hint mode and subpixel
   position. Color glyphs use `Rgba8UnormSrgb`, and transformed or large outlines
   use distance fields with derivative-based antialiasing.
   [Small-text calibration and world-space tiers](rendering-calibration.md)
   `NodeKind::Icon` fits
   a vector path into its content rect, snaps its bounds, pads stroke masks, and
   tints through `color`. `DrawList::push_icon` records a `GlyphRun`. Reusing the
   immutable icon shares its alpha mask at a given physical raster size. An
   accessible name gives a plain icon image semantics.
6. **External textures and materials.** Register
   `ExternalTextureDesc { view, transfer, alpha, sampler, owner }` under a
   `TextureId`. Premultiply filtered sprites in linear light before encoding
   sRGB. Already-premultiplied engine textures remain zero-copy. The recorded
   pass holds the `owner` lease through GPU completion. Replacing a view,
   sampler, or lease with matching alpha and transfer modes preserves prepared
   instances. Mode changes and removal invalidate the states using that texture.
   Use `Repeat` and out-of-range UVs for tiling. `NineSliceInsets::inset_scale`
   converts texel insets to logical border widths and defaults to `1`.
   - Update dynamic textures before submitting dependent draws and call
     `WgpuUiRenderer::mark_texture_updated` to refresh cached layer and backdrop
     content. Clear transparent targets to `(0, 0, 0, 0)` and write premultiplied
     RGB in the attachment's blending color space.
   - A registered `CustomMaterial` uses `material_layout()` for group 0 with
     dynamic globals, 64 B instance payloads, and clips. The material owns groups
     1–3. `set_material_bind_group` preserves prepared instances. A pipeline
     replacement or removal invalidates draws using that registration.
     `vertex_count == 4` enables instanced quads. Other counts draw in order for
     vertex-pulled geometry.
   - Sprite and nine-slice sampling preserve stretch, tile, and tile-fit
     behavior. Tiling clips the last repetition and tile-fit fits a whole number
     of repetitions. A radial sweep starts at the top at zero angle and grows
     clockwise for positive angles. CPU alpha hit testing uses the same mask.
7. **Clipping and compositing.** Outer rects and border widths snap under one
   surface rule, then inset to the padding-box radii shared by GPU, CPU, hit
   testing, and editors. Open-axis clip flags and elliptical insets fit in
   `GpuClip`. Custom materials apply `fret_clip_coverage` to premultiplied output.
   Rectangular hardware scissors, per-instance rounded clips, and simple
   per-node opacity preserve batching. `QuadDecoration` orders outer shadows
   behind the quad and inset shadows inside the padding contour. Zero blur uses
   analytical coverage. `BackgroundClip::BorderBox` places the border over the
   fill. `PaddingBox` partitions fill and solid border. Supply unfaded colors so
   `SdfQuad.opacity` applies the fade once.
   - Group fades with overlapping paint, explicit isolation, and non-default
     blend modes use isolated layer scopes. `prepare_layers` records cropped
     intermediates. Use `WgpuUiRenderer::isolated_layer_target()` for materials
     within a layer. Non-`SrcOver` scopes composite over the scene after rendering
     their contents. `DstIn` keeps destination paint in proportion to source
     alpha. `DstOut` removes it in the same proportion. `SrcIn` retains source
     paint within the destination alpha. `Difference` and `Exclusion` blend
     straight linear RGB in the overlap, combining alpha with source-over.
   - Author `mask: .clip` for `DstIn` or `mask: .invert` for `DstOut`. The mask's
     paint follows the destination paint inside the same `isolation: .isolate`
     group. `mask: .none` leaves the authored `blend_mode` active. Both mask
     operations use the existing layer ABI.
   - `PushLayer.effect` indexes a frame-local `LayerEffect`. Foreground `blur`
     (`filter_blur` in source) filters the subtree before the alpha-contour
     `drop_shadow` derives its shape from that filtered content. The renderer
     composites the shadow underneath the foreground, applies the straight
     linear `color_matrix`, then applies the layer's blend and opacity. Backdrop
     saturation adjusts the separate backdrop blur result.
   - Screen and offscreen blur sample prior paint or the host's resolved
     `BackdropSource::Copy`. Prefix replay uses a depthless 1× target and skips
     inline slots. An inline `RenderSlot` records in the root pass. An isolated
     layer containing a slot returns `RenderError::RenderSlotInIsolatedLayer`.
     To blur slot content, resolve it to a scene texture before the foreground
     pass. Supply an offscreen texture for blur behind a world panel. Zero blur
     encodes zero blur passes and captures.
   - `prepare_layers_cached` admits a single depthless, top-level `SrcOver` layer
     of built-in quads after a full prepare hit. Layers with filters, scene
     inputs, textures, materials, or slots follow regular preparation. Confirm
     the encoded work with `LayerPrepass::submitted` after enqueueing it. An
     unconfirmed attachment requires re-recording. `last_stats` reports encoded
     prepasses, filter counts, copied bytes, and peak offscreen attachment bytes.
     [Measured cache admission](adr/0023-measured-cache-admission.md)
8. **GPU debug naming and capture hygiene.** Define capture names as
   `&'static str` constants in `fret_wgpu::debug_labels`. Use
   `fret.<subsystem>.<role>` or `fret.<subsystem>.<component>.<role>` with
   nonempty lowercase ASCII segments from `[a-z0-9_]`. The `wgpu`, `host`, and
   `bevy` namespaces identify the code recording the work. Use the static names
   throughout encoding to keep `format!` allocations out of GPU capture labels.
   - Hosts can enable source groups before extraction with
     `DrawList::set_debug_labels_enabled(true)`. The shell also accepts
     `FRET_GPU_DEBUG_LABELS=1` at construction. A reusable side table carries
     component and handle names or public keys at layer, backdrop, external
     vector texture, material and render slot boundaries. A merged draw uses
     its first labelled instance. Labels never participate in batch keys.
     Capture extraction bypasses subtree and scroll replay to resolve live
     nodes. Pass the matching command label to `VelloPrepass::render_with_label`
     when encoding the vector producer separately.
   - Give every production `wgpu` command encoder, render pass, buffer, texture,
     texture view, sampler, bind group, bind group layout, pipeline layout,
     render pipeline, and shader module descriptor an explicit label.
   - Pair `push_debug_group` and `pop_debug_group` with an RAII guard. Nest UI
     prepasses under the host frame and layer and backdrop scopes under the
     prepass. End the encoder scope before submission. Mark capture and filter
     stages and draw-kind transitions with `insert_debug_marker` at batch
     granularity. `tools/check_boundaries.py` checks production descriptors,
     dynamic label formatting, and group pairing.
   - `FrameStats` sums outward-rounded primitive bounds intersected with draw
     clips in physical pixels during regular geometry collection. World panels
     use their surface-local raster extent. Overdraw is shaded pixels divided
     by prepared surface area in thousandths. Prepare reuse retains these
     geometry counters. After layer preparation, `UiPassState::last_stats`
     includes active pass and copy regions in the traffic estimate and reports
     resident layer and backdrop bytes.
     The VRAM estimate adds public atlas bytes, peak offscreen attachment bytes,
     and instance upload bytes. Hosts can publish the counters as a
     `RendererStatsSnapshot` for the DevTools performance view.

[Shared paint ADR](adr/0021-shared-drawlist.md) | [Caller-owned GPU pass ADR](adr/0022-caller-owned-gpu-pass.md)

The Pixel Art Water Tracker example uses two isolated ink layers with
`mask: .clip` and `mask: .invert`. A single quantized heightfield produces both
the water texture and its alpha silhouette. The host registers them with
nearest sampling and marks both textures updated before compositing. The example
was inspired by Aadi Chowdhury. [Run or capture the example](../crates/fret-host/examples/water_tracker/README.md) · [Design inspiration](https://x.com/AadiChowdhury7/status/2134355586468684206)

## Contract 2: `@fret(1)` Source, Compiled Assets and Reactive State

### Source and bundle admission

1. **Source & single-track Arena-IR compiler.** `fret-syntax` selects the
   grammar from the first non-trivia line `@fret(1)`, retains original bytes and
   spans in a lossless CST, and exposes a zero-per-node-allocation `GreenCursor`.
   `fret-compiler` lowers CST modules once into an immutable `ItemTree`, flat
   typed Arena `HirModule`, and `SourceMap`, then executes demand-driven linking,
   semantic resolution, `ComponentSummary` / `SlotSurfaceContract` DAG analysis,
   `Theme × Skin` LUT specialization, fused post-LUT `hir_lint` checks (with
   explicit `ProofStatus::Unknown` reporting), and canonical `.fretb` ABI v1
   emission through a session-owned `QueryDb` and immutable `CompiledLibrary`
   artifacts. `fret-compiler` enforces the exact lowercase `fret.toml` and
   `fret.lock` filenames, resolves dependencies from manifest constraints, and
   links imports through `[exports]`. Set
   `CompileOptions::projected_library_entry` (`with_projected_library_entry(true)`)
   when compiling a projected entry preview sourced from a `role = "library"`
   manifest so exported compound sub-parts retain open `@wire` and `@state_scope`
   library contract semantics. Libraries link statically; Apps and Mods produce
   deterministic ABI v1 `.fretb` bundles, and a Mod can pack assets in a flat
   `.fretpak`. Source compilation also produces a separate index keyed by
   template owner and preorder record (`MountedBundle::node_debug_origin`),
   updated on reload even for byte-identical images (bare `.fretb` mounts return
   `None`).
2. **Binary verification.** `fret-loader` enforces `#![forbid(unsafe_code)]` and
   accepts supplied bytes, binding expectations, and profile limits.
   `verify_fretb_envelope` checks the 80 B `.fretb` header. Its first 48 B
   carry identity and binding data, followed by the 16 B `AbiContract` and
   the 16 B content digest. BLAKE3-128 covers the content domain, header bytes
   `0..64` and the remaining body from byte 80. The optional 64 B Ed25519
   trailer signs a 96 B message containing the signature domain and full header.
   Check BLAKE3 (`E608`) and applicable Ed25519 signatures (`E614`) before
   comparing `binding_hash`, role and the major, minimum reader minor, feature
   mask and semantic epoch. A corrupted binding byte thus remains recoverable
   in local cache storage. `PsoCache` keys include a separate `abi_fingerprint`.
   Both `BindingOrVersionMismatch` and `IncompatibleAbiFingerprint` report `E609`.
   Only the latter permits recompilation for compatibility. The loader then
   checks the ascending section directory (`0x01..=0x11`), 16 B alignment and
   zero padding, rejecting App-only sections (`0x0A..=0x0C`,
   `0x0F..=0x11`) in Mods (`E610`) and `0x0E` in Apps. `verify_fretpak_envelope`
   checks the 48 B header, ordered directory and its digest, 16 B zero-gap
   alignment, and the payload digest of entry 0 (`mod.fretb`). Full archive
   admission checks the asset payload digests in `entries[1..]`. Mount admission
   uses `AssetProvider::probe_decoded_gpu_bytes` to enforce decoded VRAM budgets.
   Section verification independently checks `TypeTable` structure and reserved bytes,
   `FlatExprDag` exact types and live registers (including 3-operand
   `OP_LOAD_PSEUDO_STATE` watch slots with Mod `arg_c != 0` rejected),
   `u32` `PseudoStateMask` reserved high bits, `2 B` `WireAttachment` validity
   in `0x0F ControllerWireTable` (24 B header), non-portal `@state_scope` bindings in
   `0x10 StateScopeTable`, pure-static deduplicated `@theme(patch:)` records in
   `0x11 ThemePatchTable`, `RomCornerRadiusMode` tags, and resource minima
   bounded by `AdmissionLimits` (with monotonic `AdmissionLimits::tighten`).
   Admission precedes publication of bindings, routes, and runtime state by
   `fret-data`. The directory cap is 32 entries. `OP_HAS_SLOT` (0x25) and
   `OP_BOUNDED_LOOKUP` (0x26) belong to App component expressions. Guarded
   fills and wired slots require independent feature bits 9 and 10. Sibling
   watches require feature bit 11 and binding flag bit 2. Readers without
   this extension reject it. Each theme patch context targets one schema.
3. **Authority and cost.** Restricted mounts require explicit grants for host
   paths, actions, tags, assets, and schemes. Path and action grants match
   dot-delimited namespaces. Asset grants match slash-delimited canonical paths,
   with separate scheme grants. Check the candidate and reserve
   physical GPU resources including retained exits before publication. The
   restricted GPU path uses `create_sandbox_pass_state(SandboxRenderQuota)` to
   bound pixels, offscreen and filter work, glyph rasters, and atlas evictions.
   A Mod receives the narrower `@mod override` capability envelope and a finite
   `MountProfile`. Independently derived minima and cumulative limits guard load.
   The frame-boundary `ModRuntimeLedger` guards live amplification. A rejected
   candidate preserves the live mount, routes, and reservations. Host revocations
   still retire the leases they govern.
4. **Evolution.** `HostSchemaHash` pins externs, actions, controller wraps,
   material layouts, and entry ports. `PresentationHash` identifies the
   presentation revision for reload. `fret_compiler::diff_app_abi` compares public
   parts, capability masks, token and discrete-enum ABIs, and host schema hashes.
   A stale part is skipped locally (`W601`). A narrowed capability (`W602`),
   incompatible token (`E612`), target mismatch (`E609`), or quota breach (`W603`)
   rejects the Mod or schedules frame-boundary quarantine according to the ABI.
   The 12-pool relocation watermark rolls back failed Mod attachment.

[Source ADR](adr/0003-fret-source-model.md) | [Restricted mount ADR](adr/0010-restricted-mounts.md) | [Mod admission and evolution](fret-pkg-abi-spec.md#4-zero-trust-mod-mount-admission-mountprofile-frame-boundary-ledger-and-evolution-matrix)

### Composition, style, and layout

- `Layout` partitions into `Props<Placement>` for the outer box, `Props<BoxLayout>`
  for child arrangement and `Props<LayoutShared>` for direction, overflow and
  density. Use `pad`, logical `offset_inline` and `offset_block`, and physical
  `offset_x` and `offset_y` inside box and text shadows. `line_height` accepts
  `Length` or `RatioScale`.
- A registered `ControllerProtocol` supplies nominal roles and ports. A
  `slot viewport(wire: headless::ScrollArea::Viewport)` binds the selected
  single root, including replacements and relays. If a direct fill is omitted
  or its guard is false, `resolve_slot()` uses the nearest active explicit
  relay fallback. Only when none exists does it return `Absent` and select
  the slot declaration's fallback. An active fill or relay fallback yields
  `Empty` for an empty or declaration-only body and `Populated` for structural
  content. `has_slot()` is true only for a final `Populated` result.
- `component` declares typed inputs, outputs, events and slots. `...root:
  Props<...>` grants named capabilities—including standard aliases
  `Props<Surface>` (`Layout | Paint | Composite | Typography | Transform |
  Motion`) and `Props<Control>` (`Surface | A11y | Hit`)—and distributes across
  disjoint, path-complete `...root<...>` partitions (supporting property
  exclusions such as `...root<Layout - pad, Paint, Motion>`). `as export part
  name: Skin<...>` exposes a typed visual skinning/Mod endpoint strictly
  separate from headless controller `@wire` roles. Single and grouped `export
  part { a, b = c }`, `export slot` / `export slot { a, b = c }`, and `export on
  { e, a = b }` (wildcard `*` forbidden on all three) forward public visual
  parts, slots, and events directly into the public contract and `diff_app_abi`
  (`E412` enforces capability subsets on parts). True slot delegation `fill
  [inner] => slot [outer]` preserves the inner fallback when the outer caller
  omits `outer`. `@max_depth(N, remaining as rem)` (`1 <= N <= 8`, `<= 32` SCC
  clones) compiles bounded top-down `#0..N` recursive clones that preserve
  `Survivor Map` identity across depth increases, broadcast `@mod override`
  across all clones, and emit `E216` if recursion survives `#N`. `AppComponent`
  pure `let` chains auto-split into `<= 256`-op DAG segments while `Skin` and
  `Mod` remain hard-capped. `W_REDUNDANT_INOUT_SHADOW_STATE` flags manual
  `state` fields redundantly mirroring `inout x: T = state(expr)` parameters.
  `override part` and `@mod override` use explicit public part grants.
- `skin: [Base, Variant]` composes in order. Local acyclic spreads in `part`,
  `when` and `match` accept discrete parameters or constants. Match arms must
  agree on structural or style content. Public read-only `KeyedTable` imports
  use dynamically assigned schema IDs and grant no general host path access.
- Pure-static `skin` supports exhaustive CVA `match` (including tuple variants),
  `else when` / `else` ladders, token slots, and bounded `when` predicates
  compiled into a bounded static ROM LUT (`<= 64` discrete variants, `<= 512`
  entries after constant-false pruning). Layer 3 dynamic precedence locks into
  three semantic tiers (never CSS predicate-count specificity): Tier 3.1
  transient atoms gated by their own source’s disabled bit unless that source
  has an explicit disabled guard, persistent model and structural atoms
  unchanged, Tier 3.2
  explicit `.disabled` rules (including `when .disabled && .focus_visible` for
  focusable `aria-disabled` controls), and Tier 3.3 accessibility preferences
  (`.high_contrast`, `.reduced_motion`). A pseudo-state predicate reads one node
  in `O(1)` (`u32` `PseudoStateMask`), an intra-component `&handle.<state>`, or
  a cross-component same-tree `@state_scope(name)` (`scope::<name>.<state>`, bound in
  `O(1)` at mount and rejected across `@portal` with `E310`). A sibling watch also needs the same component,
  retained parent, portal and a guaranteed-once peer. Pure `@item_group`
  maintains `.first_item` and `.last_item` in `O(1)` with zero implicit negative
  margins or z-index mutations. The atomic-slot precedence is primitive
  defaults, resting values, dynamic responses, and authorized external
  overrides. Controller write routes come from typed channel bindings.
- Safe leaf defaults: `text` and `rich_text` default to `selectable: false`
  (opt in via `selectable: true` for copyable diagnostics/documents); `icon`
  defaults to `a11y: .decorative` when `a11y_label` is omitted; `icon` and
  `image` without pointer `on` handlers resolve `HitMode::Auto` to `.none`.
- `NodeTypographySlots` (`== 8 B/node`, `TextMetricsId` + `InkSlotId`)
  propagates from the rendered slot host parent (resetting to `theme_baseline`
  at `@portal` roots), paired with `.inherit` / `.transparent` ink sentinels and
  compile-time `SlotSurfaceContract` summaries for contrast proof against real
  rendered backdrops. `ThemeScopePool(u16)` and `context`
  remain strictly lexical (`0 B/node` general RAM growth).
- The read-only host tables expose 18 slots, nine each in `$view` and `$env`
  (indices `0..=8`). `$view.is_rtl` reports root direction at slot 8.
  `$env.color_scheme: ColorScheme?` at slot 7 accepts `.light`, `.dark` or `null`.
  `$env.shortcut_uses_command: Bool` at slot 8 follows the presenting tree.
  Mods can read slots 2, 3, 6 and 7 directly. Slots 0 and 1 require
  `allow_mod_hdr_headroom`. All other environment slots and `$view` are private.
- Direction defaults to LTR. Prefer mild high-contrast adjustments. A host
  providing its own preferences can call
  `preferences.ignore_system_accessibility().set_fixed_appearance(Theme::Dark);`
  in `HostApp::environment`. This resets the three accessibility flags and text
  scale, then pins the theme. Locale, safe area and breakpoints are preserved.
  Direction remains independent. Manifest `a11y = "allow"` and `rtl = "allow"`
  change lint reporting only.
- Built-in headless controller props accept closed Prelude dot-enums
  (`Orientation`, `AnchorSide`, `AnchorAlign`, `Placement`, `ColorScheme`,
  `Activation`, `Visibility`, `Collision`, `KeepLifecycle`, `SelectionMode`,
  `Presentation`, etc.); legacy string literals are rejected with `E205`.
  Controller distances use `Length` with units.
- `@high_contrast` marks a theme declaration. Stack entries combine by OR.
  A lexical child inherits each contribution until it overrides that schema.
  `when .high_contrast` reads `$env.prefers_high_contrast || scope.is_high_contrast`
  in `O(1)`. Direct environment reads keep the host value. Guarded layout and
  typography metric writes mark `SUBTREE_USES_THEME_GEOM` up the lexical chain
  even when inactive. Either contrast transition forces `PAINT | METRICS | LAYOUT`,
  including color-only switches that change a literal border width.
- `@theme` applies typed token tables in lexical scope (`@theme(apply: ...)`)
  and pure-static inline token patches (`@theme(patch: { ... })`, RHS restricted
  to `ConstExpr` and static user `$Token` with `TokenSchemaId >= 2`, baked at
  link time into deduplicated static `ThemeContextId` entries in `0x11
  ThemePatchTable`, rejected in Mods with `E507`). In a list of themes the
  last applicable table for a schema wins. `ThemeScopePool` keeps scope state at
  `0 B/node` overhead. A paint switch replaces the scope context and refreshes
  its dynamic paint readers. Metrics and layout changes walk only marked lexical
  branches. Projected slots retain the caller's lexical theme and `context`
  while inheriting rendered-host `NodeTypographySlots`.
  Portals retain lexical theme, direction, and context while resetting
  typography to the scope baseline.
- Paint-domain corner derivation: logical edge-pair radii (`radius_start`,
  `radius_end`, `radius_top`, `radius_bottom`) and `radius: .concentric` /
  `.parent_radius` (with optional mixed per-corner overrides) resolve during
  paint extraction in a `16 B` preorder `ConcentricFrame` stack using
  `max(0.0, parent_corner - min(border_h + pad_h, border_v + pad_v))` per corner
  without perturbing Taffy layout.
- `fret-core` encapsulates Taffy. Host APIs use `fret_core::Direction` and Fret's
  retained layout types. The seven v1 topologies `row`, `col`, `flow`, `grid`,
  `grid_lanes` (masonry), `stack` and `frame` use one `Size` slot per axis.
  `TextStyle::direction` defaults to `TextDirection::Inherit`, so `.start` aligns
  Latin text and digits to the right in RTL layout. Explicit `TextDirection::Auto`
  opts into first-strong paragraph detection.
  `.contents` preserves lexical ownership while splicing flow children into the
  effective layout parent. `@container`, `split_scope`, and `@portal` have bounded
  layout proofs. Exact container size reads use only axes whose settled extent
  was assigned independently of descendant content.
  `1dp = 1px * hud_scale` is independent of display `scale`, and
  `1rem = root_font_size * font_scale` is independent of `hud_scale`. The 64-bit 10,000-node heap
  limits are 8,350,000 B before layout
  and 8,600,000 B after layout (`NodeTypographySlots == 8 B`, `0 B/node` general
  RAM growth for `@wire`, `@state_scope`, `@theme(patch:)`, and `.concentric`).
  The v1 SoA and scope-pool addition stays within 200 KiB. Warmed no-op frames
  and steady-state continuous update/render paths perform strictly `0 B` heap
  allocations. Compiler, mount, reload, rollback, and layout hot paths fit
  within the default Windows **1 MiB `opt-level = 0` thread stack budget**
  (gated continuously on unoptimized Windows debug builds).

The performance tests count work independently of frame timing.

- A 3,000-row order table with wrapped text visits at most 120 paint nodes,
  skips at least 2,950 rows and visits at most 80 hit-test nodes. Hover, scroll
  and reorder output must match uncached extraction. Warm hover and scroll
  allocate zero bytes. Native text bounds are valid only for the measured
  content width, font scope, scale and presentation. Both replayable final
  layouts retain their ink bounds across resize reversals. Vertical clipping
  must account for accents and descenders restored by cap trimming. Animated
  redraws use the sampled box, and unbounded ink disables range culling for
  the affected branch.
- Sorting 3,000 keyed rows preserves their identities, flushes zero binding
  nodes and returns to `WakeDemand::Parked` on the settled idle frame.
- Translated virtual rows use at most two draws. A 120 Hz HUD with 40 status
  bars and 128 translated damage labels uses at most three. Neither scene
  breaks batches on translation changes.

[Skin ADR](adr/0004-single-node-cascade.md) | [Theme ADR](adr/0007-lexical-themes.md) | [Layout ADR](adr/0015-incremental-layout.md)

### Bindings, actions, and privacy

- Shared typed `extern` values live in `DataStore`. Package-scoped
  `export(package) bus Name { extern ...; action ... }` declarations organize
  host contracts under qualified `Name::member` `PlaceExpr` paths and flatten
  byte-identically into `0x0A` using derived `"<snake_case(Name)>.<member>"`
  keys (unless aliased; bare `export bus` emits `E109`, Mod emits `E507`).
  Instance-local state stays with its owning instance. `DataStore::flush`
  settles shared computed paths and drains bindings for the target tree. A mount
  flush settles its own bindings. Changed paths notify their readers and
  equality cuts off propagation. Mounts retain extern type and write contracts
  while live. Each mount verifies its tree and store. Unmount releases local
  state and subscriptions. `DataStore::remove_tree` releases the tree's mounts.
  `AppComponent` expressions may use `256`-capped `find_key`/`contains`
  (`OP_BOUNDED_LOOKUP`, public discrete keys, `E611` in AppSkin and `E610` in Mods, `Fault` on
  `len > 256`), and headless `Combobox` projects `O(1)` `selected_labels`.
- `.fret`-first Rust host bindings (`fret_bindgen::compile_package` /
  `compile_package_for_build`) bind both source and `.fretb` mounts through
  `HostBindableMount`, emit `bus`-scoped modules, `EntryPortDesc` per-instance
  ports, `@material` `#[repr(C, align(16))]` uniforms, zero-allocation typed
  `TokenHandle<T>` queries (`resolve_token`), and composable `WriteLens` /
  `SettleBackend` settlement (`Edit<'s, P, C>` / `#[must_use] Settled<'s>`).
  `WriteLens` checks `EditPhase` before cloning so `Begin`/`Live`/`Cancel` keep
  `0 B` heap allocation, and generated `settle_write<B: SettleBackend>` erases
  to `&mut dyn SettleBackend` + `#[inline(never)]` non-generic dispatch to avoid
  monomorphization bloat. `fret-host` pairs this with `LiveMount`,
  `AppHost::with_mount`, `HostedSurface::parts_mut()`, and
  `KeyedVecAdapter<K, T>`. Hostless domain kits derive `#[derive(UiCodec)]`
  with `TYPE_LAYOUT_HASH` layout verification (replacing retired
  `#[derive(UiViewModel)]`).
- Keyed tables belong to one DataStore. Bind a live local handle with `set_keyed_table` (returns `Result<bool, StoreError>`)
  or pass `UiValue::U64(id.get())` through a typed parameter or context. Use `ValueKey::U64`
  for unit enum ordinals and RowKey. Reads borrow the entry and watch its hash bucket
  on hits and misses. Equal writes leave both revision and epoch unchanged. An idle
  flush skips table readers. Each reader retains two tables inline and compares its
  mask against at most 64 changes. Clear, drop and history overflow invalidate older
  readers. Recycled rows discard watches before projecting the next occupant.
  Existing scalar writes, steady flushes and warmed row recycling allocate zero bytes.
- A one-way `:` binding supplies a value. `inout x: T` requires `<=>` and a
  writable place (`= expr` emits `E414`). `inout? x: T` is a zero-slot optional
  pure relay forwarded with `<=>?` (`= expr` emits `E414`; `Bool?` does not
  silently coerce to `Bool`; reads require `is_provided(x)` narrowing -> `E415`).
  `inout x: T = state(expr)` explicitly allocates one uncontrolled local backing
  slot (bare `inout x: T = expr` emits `E414`). `W_READONLY_INOUT_BINDING`
  flags accidental one-way bindings. Use `<=>` to keep writeback or omit the
  input for local ownership. A supplied null can retain a
  writer; omission either selects the explicit `state(...)` slot or falls
  through an `inout?` relay. `using .change | .blur | .enter` spells the
  available policies. Validate event effects as a batch. Evaluate operations in
  order against staged values, then publish successful local changes and ordered
  host intents together. `set` updates local state and `write_intent` proposes an
  edit. The host settles domain writes and Undo. A vector-channel write merges
  the edited channel into the latest accepted parent value. Bindgen preserves
  the declared action shape, including absent payloads, explicit nullable values,
  named fields, and lossless `u64`.
- `PasswordInput` and `SecretPinInput` bind `inout value: String`. On `text_input`
  and `text_area`, `secret: true` emits `ROM_NODE_SECRET` (`1 << 2`). The runtime
  sets `SemanticsFlags::SECRET`, blocks clipboard copy and cut, redacts AccessKit,
  Inspector and DevTools output, isolates glyphs with `PrivateGlyph` and scrubs
  `StagedEditorText::Secret` with `zeroize`. A reveal affects visible pixels only.
  A string copied into a label, action or log has no automatic redaction.
- The host classifies each physical `DataStore` path. A `Sandboxed` Mod cannot
  mount a binding to a `PathPrivacy::Secret` path, read or write it, or import it
  as a `KeyedTable`, even when allowlisted. On `Trusted` mounts, only editors
  with `node.secret` may read it. Promoting an existing path immediately revokes
  other reads and animation `restart` triggers. [Privacy decision](adr/0033-sensitive-control-redaction-and-physical-mod-isolation.md)
- Public snapshots include public initialized source values. Hydration applies
  compatible values through normal dirty notifications. Mount the same named
  scope before hydrating its local values.
- A typed `PatchOp` pins a physical source declaration and expected baseline.
  Preview validates affected candidates and reports changes to values, routes,
  privacy, and sessions. Publication rechecks the baseline and writable scope
  before installing the approved files with atomic per-file replacement. On
  failure it performs best-effort rollback of files already installed and
  reports any rollback errors alongside the publication error. [Tooling ADR](adr/0024-validated-tooling.md)

[Reactive-state ADR](adr/0006-reactive-state.md) | [Host-settled edits](adr/0011-host-settled-edits.md) | [Language specification](fret-language-spec.md)

### Hostless seams, retained mounts, and virtualization

- The host injects localization, locale revision, document direction, and font
  fallback. The compiler checks each `t(...)` against the pinned scalar and inline
  signatures. Resolution discards a failed locale's partial output before trying
  the next admitted locale. `rich_text` places inline boxes in translation order
  and exposes their alternatives at the corresponding accessible positions.
  Binary VM requests first call the injected `Localizer::format` or
  `format_inline` with the owning manifest's package name as `domain`,
  the message's `key` and optional dotted `attr`, and public named scalar
  arguments. No explicit plural count or wording context is invented: Fluent
  selectors consume named arguments. A missing host key, rejected override, or
  unknown inline name falls back atomically to the compiled catalog's exact
  locale, primary-language match, or canonical row. Changing `revision()`
  invalidates mounted localized bindings, including same-locale catalog edits.
  Idle frames at the same revision allocate nothing after warmup. Core crates
  do not depend on Fluent; `PseudoLocalizer` can wrap any host implementation.
  [Localization ADR](adr/0008-injected-localization.md)
- The host injects assets through `AssetProvider`. It registers ready textures
  before publishing them with `DataStore::set_texture_resolution`. Pending and
  failed results can use a fallback or omit the texture draw. `ResourceMap`
  supplies atlas and slice metadata, and `set_render_target_resolution` binds
  host-registered render targets. Composite providers fetch, revise, and release
  assets through the same owner. LiveOps updates validate bytes before
  publishing revisions and removals together. [Asset ADR](adr/0009-asset-resolution.md)
- A mount owns its authored children and bound properties. Hosts set bound values
  through `DataStore` and attach Rust-owned children through a trusted `host_slot`
  or registered extension container. `MountedBundle::host_slot` looks up
  the attachment by its authored key. A surviving attachment retains its Rust
  children in order. A retired attachment retires the attached subtree.
- Reconcile validated assets in place. The `Survivor Map` matches explicit handles
  by component instance, loop-key stack, and handle symbol, and anonymous stateful
  sites by owner, loop-key stack, static lexical call-site ordinal, and callee or
  tag. Before transferring live focus, drafts, IME, captures, and tracks, reload
  enforces `AttachmentCompatibility` (`compatible_attachments`): matching `2 B`
  `WireAttachment` role, matching owning controller ancestry, and matching bound
  `@state_scope` consumer descriptors `(scope_name_hash, watched_mask, negated,
  anchor)`. Incompatible attachment changes reset affected sessions cleanly.
  `PatchImpactReport` describes affected resources. Consumers that opt into
  `MountDelta` reset `sessions_reset` before rebinding and release `removed`
  instances. [Reload ADR](adr/0005-keyed-reconciliation.md)
- `VirtualRowPool` reuses retained slots around a bounded visible window. Adapter
  keys identify items and surviving keys retain their state. `for item in
  @virtual(adapter, ...)` reads a host-injected `VirtualAdapter<T>` under a bounded
  viewport. The viewport and loop share the adapter revision. Visible items,
  adapter pins, and overscan share the provider capacity. For each active seat,
  the mount can hold one focused occupant and one pending IME occupant through
  window changes. A reused slot retires its prior
  routes and semantic IDs. Capture a `SlotToken` for deferred work and validate it
  immediately before delivery. Two-dimensional grids retain the
  `(row_key, col_key)` pair. [Virtualization ADR](adr/0014-keyed-virtualization.md)

### Headless Controller Authoring

`ControlSpec` and `CONTROL_TAGS` publish all 50 canonical built-in contracts
for `BaseRuntime`. `wraps headless::<Controller>` binds a component root to its
controller, while `wraps headless::<Controller>::<Role>` and
`@wire(headless::<Controller>::<Role>)` bind structural sub-roles via a fixed
`2 B` ROM `WireAttachment` (`0 B/node` RAM) strictly decoupled from visual/Mod
`as [export] part` names (runtime controllers never inspect visual `part` names,
eliminating cross-component visual collisions while retaining same-kind nested
controller isolation and `Display::Contents` trigger delegation). Custom
controllers use their registered descriptors. One primary owns activation,
focus, role, and geometry. Decorators claim or observe admitted secondary routes,
with at most one claimant per exclusive route and live generation.
`MountedParts` consumes mount deltas and `ControlProjector` applies `Projection`
to the owner. `ControlReadView` and `StepOutput` describe a transition with
`EffectOp`s and an optional `EditProposal`. `ControlledPort` settles receipts by
edit key and current revision. `ValidationKey` identifies the current field
validation request and value generation.

`UiSchema` and `UiReflect` supply reflected field metadata. `UiReflect::try_set_field`
applies a write or returns `FieldRejection` with the object intact. The inspector
reports `Consensus<T>` independently from edit eligibility. `InspectorController`
groups `Begin`, `Live`, `Commit`, and `Cancel` by gesture and submits stable target
IDs to a host `TransactionSink`. The sink applies an edit atomically and returns
canonical values, or returns a `WriteRejection` that preserves the draft.
`HistorySink::new(&mut history, &mut sink)` records accepted, nonempty edits in Core's `EditHistory`. [Edit settlement ADR](adr/0011-host-settled-edits.md) | [Headless controls ADR](adr/0012-skin-agnostic-controls.md)

## Contract 3: Unified Input, Cues, Semantics & Dock Host (`fret-core`, `fret-a11y`, `fret-host`)

### Input, IME, and cues

- Each surface supplies a logical extent, physical content rectangle, safe
  insets, and invertible mapping. Root sizing modes include `Surface`, `Pane`,
  `IntrinsicCrossFill`, and `Intrinsic { max }`. Presses in letterbox bars pass to
  the scene. Resolve a fresh press against the HUD, eligible 3D panels, and scene
  occlusion, then hold its owner through release or cancellation. Active 3D
  captures project onto the panel plane. `WorldPointerRouter::pointer_verdict`
  reads sequence ownership and passive hover in constant time.
- `UiTree::dispatch` routes pointer, keyboard, gamepad, and IME input under
  `DispatchOptions` and returns `InputResponse`. `NodeEligibility` applies reachability,
  modal, focus, and read-only rules. `AlphaMaskHitFilter` admits opaque sprite points
  for screen and ray hits. `capture_pointer(CaptureRequest::edit(spec))` ties capture and pointer-lock
  lifetime to edit eligibility. Read-only text retains selection and copy.
  During a held selection, committed wheel, trackpad and inertial scrolls
  reproject the captured pointer when an ancestor or a viewport in the same
  selection scope moves. This includes scrolls resumed above a controller.
  Clamped deltas and unrelated viewports leave the selection unchanged.
- A container with `overscroll: .contain` stops chaining at the edge of an axis
  with positive scroll range. Zero-overflow axes pass the delta along the hit
  path. `RoutingTrace` exposes the decision and responsible node on demand.
- `scroll.progress_x` and `scroll.progress_y` project the current offset onto
  the published range as a read-only `0..=1` ratio. The layout origin is `0`
  and the far edge is `1`, including on reversed axes. A missing host or an axis
  with no range yields `0`.
- `scroll.can_scroll_x` and `scroll.can_scroll_y` are read-only `Bool` paint
  queries. An axis is `true` strictly when its measured maximum scroll range is
  greater than `0.0`, and is `false` for a non-overflowing axis, a missing host,
  or a hidden host. They are paint-only and share the zero-relayout,
  zero-steady-state-allocation update path of `scroll.progress_x/y`. Layout,
  text measurement, and control-flow sinks reject both queries.
- A binding first reads the nearest live visible scrollable node on its ancestor
  path, including itself. If that search reaches the nearest enclosing `@scroll_scope`,
  the scope becomes a strict boundary. The resolver then searches only that
  scope's owned subtree in preorder for the first live visible scroll host. It
  skips the scope's nested `@scroll_scope` subtrees, portal boundaries,
  `Display::None`, exiting snapshots, and control-hidden hosts. It never falls
  through the scope to an outer scroller. A portal bounds both ancestor and
  scope searches. Paint, composite, transform, and material bindings update
  after layout and before extraction without triggering another layout solve.
  An isolated scroll view can use a sibling `mask: .clip` gradient driven by
  `scroll.progress_y` and `scroll.can_scroll_y` to fade the edges only when
  content overflows. [Scroll source form](fret-language-spec.md#23-strict-extrinsic-vs-intrinsic-dichotomy-dual-axis-aspect_ratio-lock-portal-overlay-plane-and-container-preorder-invalidation)
- `scroll_view` accepts the nullable typed record `scroll_bounce`. A non-null
  record requires `enabled: Bool`, `resistance: Ratio` in `0..=1`,
  `max_overscroll: Length` in `0..=4096` logical pixels (never parent-relative
  `%`), `response: Number` in
  `0.0001..=1000`, and `damping: Number` in `0.0001..=16`. Surface units are
  resolved to logical pixels before projection. Numeric fields must be finite;
  invalid dynamic records fall back to the Core default. Despite its historic
  name, Core's `ScrollBounceConfig::max_overscroll_ratio` stores logical pixels,
  not a viewport ratio. The engine default is exactly
  `enabled: true`, `resistance: 0.28`, `max_overscroll: 36px`,
  `response: 19.0`, and `damping: 1.0`. Omission, `null`, or removal during a
  reload or streaming reload restores that default and clears the sparse override.
  Live rebound changes preserve the sampled position and velocity within the new
  limit. Each rebound segment settles after at most 60 seconds of injected time.
- Node-attached `@flip(key: "selection", duration: 160ms, curve: .ease_out, mode: .redraw)`
  registers a layout FLIP track in the existing 52 B motion record, with bits 10
  (FLIP) and 11 (scale, requiring FLIP). Duration is required, finite, and bounded
  to `0ms..=60000ms`; curve and mode default to `.ease_out` and `.redraw`. Mode
  accepts `.redraw` or `.scale`. Installation precedes geometry and visibility
  updates. The first frame without a previous positive border box or matching
  departure is settled. The optional `key` must be a non-empty public constant
  `String`. It creates a shared-element handoff using a stable component-instance
  namespace plus the constant key. The keyed
  node's item-loop identity is excluded, while sibling component instances,
  including instances created by a loop, remain isolated. A captured departure
  is eligible for the next two animation ticks. The Core host
  clock advances the track, reduced motion snaps it to the destination, and a
  settled track returns the wake demand to `WakeDemand::Parked`. Playback performs
  no per-frame heap allocations after warm-up. Both reload paths preserve unchanged
  active flights when the directive remains; removal retires the track, key, and departure
  snapshot. A continuously visible sibling with the same key keeps its own layout
  sample when another node arrives. `Tabs` keeps measurement and
  coordinate conversion in its controller and uses the same Core FLIP playback
  for its indicator without stacking a second spring paint transform. Live projected
  size changes preserve the current rectangle and velocity. Duration changes
  adjust the deadline relative to the start of the flight. Reduced motion takes
  effect only after successful surface publication.
- One snapped text origin drives glyphs, caret, selection, hits, baseline, and
  IME positioning. `ime_query` supplies current geometry. The Wayland surrounding
  text bridge publishes at most 3,999 UTF-8 bytes. It checks the session,
  document revision, excerpt origin, directed selection, and byte boundaries
  before deleting around the selection. A dependent commit requires both
  directed endpoints and the surviving excerpt bytes to match the requested
  deletion. IMM32 can continue a nonempty preedit only while the editor still
  marks the same committed target and the visible text matches the preedit.
  AppKit callbacks share a working UTF-16 window for synchronous reads. After
  delivery and application callbacks, the editor owns the authoritative text,
  selection, and preedit. The host drops dependent ranges after clipping,
  explicit replacements, or unexpected changes and republishes the editor
  window. An implicit finalizer uses the complete editor mark even when no
  grapheme fits the window. Independent typing uses fresh edit credentials. Geometry
  changes alone do not retire an edit. Each native edit reaches the admitted
  `TextInputTarget` once.
  A `Pending` result fences dependent native ranges until the target publishes
  its host decision, including a veto at the same revision. The app retains the
  proposal while the host drops the remaining native queue.
- For sensitive input, use `commit_secret_editor` with a host
  `SubmitGrant`. A one-shot `SubmitReceipt` revalidates the current draft
  and privacy generation before consumption. The receipt allows the authorized
  host to retrieve the value after the submit intent arrives.
- Navigation, activation, cancellation, and edits carry their `SeatId`. Edits
  also carry `SurfaceId` and `TransactionId`. Each seat owns its focus, gamepad
  engagement, active input device, and glyph family. The host supplies
  primary shortcut modifiers. `@focus(...)` sets neighbors and fallback policy.
  `keymap` and `@shortcut` declare scoped routes. Choreography advances on the
  host clock. Set `UiTree::set_cue_capacity` and drain `UiTree::drain_cues()` to
  read seat-tagged cue feedback.

[Input routing ADR](adr/0018-unified-input-routing.md) | [Text editing ADR](adr/0016-retained-text-editing.md) | [Motion ADR](adr/0020-data-driven-motion.md)

### External driver

Build `fret-host` with the default-off `external-driver` feature and opt in with
`FRET_DRIVER=stdin` or a local `FRET_DRIVER=socket:...` endpoint. Socket requests
carry the session token. Commands use version 1 NDJSON. `hello` lists supported
commands and `list_surfaces` lists window IDs and `input_denied_windows`.

`dispatch_input` and `perform_action` return a `routing` receipt alongside the
existing result or error. `blocked_by` can identify `input_denied`, `modal`,
`focus_trap`, `disabled`, `capture`, `hit_none`, or a more specific route
boundary. `moved_target` compares the live queried occupant's visual bounds
with the bounds in its lease. A moved, stale lease still yields `stale_capture`.
`clipped_target` indicates a point inside the queried target's box that was
outside a clip on its paint route. Input receipts expose routing decisions
without emitting input text, action payloads, or internal node IDs.

| Command | Arguments in addition to `version` and `id` | Result |
| --- | --- | --- |
| `set_input_denied` | `window`, `denied` | Fence or reopen native and driver input for one window. A headless session uses window ID 1. |
| `capture_frame` | Optional `surface` and `format` (`png` by default, or `rgba`) | Frame ID, extent, virtual clock, encoded byte length, and work counts. |
| `record_start` | Optional `surface` and `format`, required `capacity` | Start a new recording. `advance` and every `settle` frame on the selected surface append to the ring. |
| `record_stop` | | Stop appending and retain the recorded frames. |
| `record_dump` | | List frame metadata oldest first. |
| `read_frame` | `frame_id`, optional byte `offset` (default 0) | Hexadecimal bytes in `data`. Follow `next_offset` until it is null. |

Omitting the surface selects the active one. The fence retires pending input
sequences and expires with the executor. Observations, offscreen rendering,
and native window lifecycle events remain available while input is fenced.

Capture renders the selected hosted surface's draw list independently of
swapchain acquisition. Zero-size minimized windows use the most recent valid
mapping when available. The image contains hosted UI paint. OS chrome,
neighboring panes, and host compositor callbacks belong to their own targets.
RGBA bytes are tightly packed, straight-alpha sRGB. One still capture and one
recording are retained. The hard limits are 32 MiB per frame, 64 MiB and 64
frames for the recording, and 16 KiB of decoded data per read. Evicted frame IDs
return `no_match`.

`work` reports layout passes that solved a root, Parley shaping passes, and
public atlas texture uploads. `settle` reports the last virtual frame's counts.
Only commands that render to an offscreen GPU target incur driver atlas uploads.
Software captures and advance-only frames report zero GPU atlas work.
[Driver tests](../crates/fret-host/tests/suite/external_driver.rs)

### Presence and semantic projection

- Conditional branches and overlays settle closure before payload flush. A
  bounded exit snapshot retains last-frame paint and its resources. Input, focus,
  commands, and semantics retire at close. Reopening can resume from the current
  sample and invalidates the retiring `transition_epoch`. Placement supplies the
  animation pivot. `@portal` and `@anchor_to` place overlays in the declared host
  plane, including panel clipping and modality where configured.
- `DismissAttempt` requests modal closure on Escape or primary scrim press.
  Closure begins only on acceptance, and the modal consumes the initiating
  gesture through release. Outside light dismissal can close a linked menu group
  and forward the initiating press when configured. Tooltip timing uses host time
  and warm-group grace. World panel portals remain within their owner. The host
  can project scene occlusion through `WorldUiPanel::project_occlusion`.
- `HostCommand::OpenPopup` presents a distinct admitted `SurfaceId` with native
  global positioning and tracks its owner and anchor. `HostCommand::ClosePopup`
  retires it. Use in-tree popups on platforms without global positioning.
- `SemanticsNode` supplies one projection for AccessKit, observers, and tests.
  Relation accessors expose ordered, deduplicated label and description targets
  and remove them on retirement. `A11yCursor` reads incremental geometry,
  semantic, and removal updates. Moving or scrolling a published container reuses
  descendant state and text runs. Recycled slots rotate external `AccessId`s. Idle windows coalesce semantic-only
  flushes before swapchain acquisition with zero GPU submissions. `show(None)`
  publishes an empty window root. `UiObserver`, `UiSnapshot`, and `FrameStats`
  expose opt-in observations.
- Toggle buttons expose explicit `pressed` state, editable comboboxes route string
  actions through the editor, and numeric controls can expose a spoken value
  alongside the range. Tables expose retained column counts. Urgent toasts use
  an assertive live region independent of visual admission. `a11y: .decorative`
  hides visual chrome from semantics and focus while preserving paint.
  `HostApp::handle_semantic_action` gets first claim on validated activation,
  numeric edits, expansion, and collapse. Returning `false` delegates to the
  built-in controller. `ShowContextMenu` resolves the eligible context target.
  Text edits route to the core editor and notify the controlling component.

[Presence ADR](adr/0013-retained-lifecycle.md) | [Semantic projection ADR](adr/0017-semantic-projection.md)

### Scoped commands

`CommandContext` captures a route on one tree, surface, and seat. Layers inherit
their opening context. A sparse slot resolves from the nearest unmasked provider.
Host `ContextFallback` layers resolve missing values in priority order and revoke
their snapshots on update or retirement. Supply `with_origin` and a host-owned
`with_owner` lease for a foreign tree. All non-shared resolved values must agree
with the route's `ContextDomain`. `CommandRegistry::set_context_validator` checks
application handle generations and consistency.

Use `evaluate_command` for ordinary command surfaces and `evaluate_overlay_command`
for a selection that closes a layer. Obtain display context from
`layer_command_context` and execute with the selection event's snapshot and the
same explicit arguments. Execution checks liveness, authorization, and eligibility
before closure, focus restoration, or action delivery. Check both the target
and the captured focus after closure. The host owns `UndoPolicy`. Chords retain
first-stroke scope. A disabled match consumes the shortcut and hover-first
routing preserves keyboard focus. [Scoped commands ADR](adr/0019-scoped-commands.md)

### Docking and native presentation

- `dockspace::host::LogicalHost` owns splits, tabs, and contained floats.
  The host supplies geometry, pointer clearance, and time. Redraw after
  `paint_display_list_with` returns `Deferred` and settle each ready token with
  `finish_presentation` as `Presented` or `Dropped`. Only a presented frame
  changes visible placement, pane input, and window semantics. Composition retains
  pane draw resources and clips in dockspace order. CPU damage includes the old
  and new bounds of moved panes.
- A same-item layout change retains the tree, scroll, drafts, and preedit and
  translates the IME caret into window coordinates. Changing the editing target
  ends the old session first. `active_document_context` follows committed focus
  and Document/Utility roles. A focused composition owns keyboard input before
  dock chrome and drag cancellation. Otherwise Escape cancels a captured dock
  drag and consumes its matching release. `FloatPane` requests a contained float and `CloseTab`
  requests an app-approved close. Persist dockspace documents with stable
  external item keys.
- `DragPayload` carries item handles and `Move`, `Copy`, or `Link` effects. For a
  host-handled drop, capture a receiving-tree receipt with
  `capture_drop_destination` and pass it to `DragSession::complete`. Check a
  deferred `DropDestination` before delivery. Retired destinations cancel the
  drag. A cross-window drop arrives with `source == None`. `ExternalDropHandoff`
  carries a lease to an external 3D destination. Dropped or revoked handoffs
  settle as cancellations. A `DropTarget` admitting `DragKindId::EXTERNAL_FILES`
  receives one `UiAction::ExternalFileDrop` with the target and ordered paths.
- `HostSession::with_gpu` accepts the engine's WGPU resources, requirements, and
  `DeviceErrorState`. The engine forwards errors and device loss. After loss,
  `HostApp::recover_shared_gpu` supplies a matching replacement and fresh observer.
  The host creates a replacement for a host-owned GPU. `HostApp::on_gpu_recovered`
  rebuilds application resources after device-scoped state and surfaces reset.
- The host syncs window and titlebar theme, zoom, platform preferences, and
  locale before resolving bindings. An explicit theme update survives a native
  query that offers no theme. `HostApp::environment` can override preferences
  per surface. `HostApp::on_actions` borrows `ClipboardService`. Its
  `read_preferred` negotiates representations in caller order. Text truncates
  at complete grapheme boundaries. HTML, RGBA8 images, and custom bytes must
  fit intact. Native backends can materialize the representation before the
  return-size check. Automatic input and primary-selection pastes are limited
  to 1 MiB. Closing a window and exiting the session use distinct `CloseReason`s.
  Session exit asks each admitted window before retiring its surface.
- `PaintOverlay` and `CursorResolver` are borrowed for their calls. The paint
  callback runs in the widget's transform and ancestor clip. Cursor resolution
  uses the eligible hit route, including after stationary-pointer reconciliation.
  `request_anim_frame` wakes the next frame from input and is consumed after
  presentation when issued during a frame. Renew the request for ongoing work.
- Label reveal counts extended grapheme clusters. After-shaping reveal keeps
  full layout and masks paint. Before-shaping reveal measures the visible
  prefix. Per-glyph effects use the host clock and settle under reduced motion.
  Editors count maximum length in Unicode scalar values, with UTF-8 and UTF-16
  offsets for editing and IME.
- WebViews, video, maps, and external 3D composite through offscreen `TextureId`,
  `render_slot`, or `Viewport` surfaces. Fret owns their shared clip, transform,
  hit testing, and z-order. Independent native windows and popups retain their
  host-owned lifecycle. [Hostless runtime ADR](adr/0001-hostless-runtime.md)

### Localization extraction and host overrides

`fret l10n extract <source.fret|dir> [--format json|ftl] [--out <path>]`
walks the source import/re-export closure, including transitive packages by
default. `--no-deps` keeps only the root package. The usual `--root`,
`--package @org/pkg=<dir>`, and `--builtin` resolution options also apply.

JSON is the default: a stable, pretty-printed array sorted by domain, key, and
attribute. Each row contains `key`, `attr`, nullable `domain`, sorted
`args` and `inline` names, nullable canonical `default` pattern text,
and sorted logical URI/line/column `locations`. Manifestless sources have
no domain. Use this format for custom Rust/JSON/CSV/game StringTable or TMS
pipelines; implement `Localizer` without any Fluent dependency.

FTL templates preserve canonical reference patterns and group messages under
`# domain: @pkg/name` headers, with source and signature comments. Dotted
keys become Fluent attributes; inline slots retain `data-l10n-name` spans.
If two domains reuse the same Fluent ID, extract those packages separately or
use JSON: a single flat Fluent resource cannot distinguish duplicate IDs.
Generated templates include a dependency-scope header so the existing
`fret l10n <source> <catalog>...` command can validate the same source closure.
Ordinary catalogs retain root-package-only validation.

`fret l10n extract src/main.fret --format ftl --builtin --out zh-CN.ftl`
creates a translator starting point. Load translated text with
`FluentCatalog::new("zh-CN", [translated_ftl])` and install
`FluentLocalizer::new(catalog)` through `DataStore::set_localizer`.
The default Fluent catalog accepts both application IDs and official registry
IDs such as `fret-ui-app-close = 关闭`; an unregistered package domain uses
that default chain. `set_domain` explicitly selects an isolated per-package
chain for colliding IDs. Missing translations return `false` and keep
the compiled package's fallback copy visible. `format_inline` supports named
span placeholders in translator-selected order. Update catalog resources to
advance the localizer revision without remounting the tree.

### Tree and surface ownership

- The docked primary window composites the visible `HostedSurface`s of one logical
  dockspace. Each independent window or native popup presents its own active
  surface. Floating panes remain in the primary container.
- Each `UiTree` owns one `LayoutState` with one logical geometry per `NodeId`.
  Multiple projections of that layout can share prepared geometry. Simultaneous
  interactive views with different layouts of the same HUD use independent trees
  and can share `DataStore` values.
- Advance motion once per tree per frame. `SurfaceFrame::finish` takes a tree-level
  tick on each call. For multiple presenting roots in one tree, tick once and
  lay out and extract additional roots directly. [Hostless runtime ADR](adr/0001-hostless-runtime.md)
- Cross-crate public structs that can gain fields over time (seam options,
  snapshots, capability sets, and render/theme descriptors) either keep private
  fields with builder/accessor methods or carry `#[non_exhaustive]` with
  `Default`, so downstream engine hosts construct them without brittle
  exhaustive struct literals while defining crates retain internal exhaustive
  destructuring on reload/rebuild paths. Fixed-definition value types (`Rect`,
  `Color`, `BorderWidths`) are exempt.
