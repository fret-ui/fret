# Fret Compound Component & Headless Controller Design Traps

Recurring failure modes caught during adversarial audits of `@fret_ui/app`, `@fret_ui/studio`, `@fret_ui/game`, and `fret-base` compound primitives. Run this pre-flight checklist before declaring any compound primitive or controller seam complete.

### Quick Symptom Index (`T1`–`T20`)
| Symptom | Trap | Symptom | Trap |
|---|---|---|---|
| `default_open` / `default_selected` silently ignored | `T1` | Nested same-kind controller hijacks / leaks ownership | `T8` |
| Compound sub-primitive (`TabsClose`, `DialogClose`) event dead | `T2` | `Display::Contents` wrapper stale focus/target | `T9` |
| Wrapper slot erases inner default fallback | `T3` | Stale `INVALID`, pinned `DISABLED`, gesture key drift | `T10` |
| Ancestor hover (`Carousel` pause) blocked by child | `T4` | `Escape` reopens `HoverCard` on same turn | `T11` |
| `E205` typed `RowKey` or `E207` item name clash | `T5` | False `unprojected_control_pseudo` after new `fret-base` role | `T12` |
| Sibling default consumer reads stale `provide` context | `T6` | Per-frame heap spill during drag/hold/scroll/paint | `T13` |
| Invisible inverted ink or sliced outer joined corners | `T7` | Radians/degrees, wake order, or hollow pixel probes | `T14` |
| Control loses `.pressed` on `PointerDown` after capture | `T15` | Trigger label/checked state freezes during popup exit | `T16` |
| Dark segmented pill looks darker/sunken than tray | `T17` | `border_start` touches text or invisible resize handle | `T18` |
| `fill viewport` loses `ScrollArea` wiring (`E205`) | `T19` | Outer-padded scroll shell slices borders at 125%/150% DPI | `T20` |

---

## A. `@fret(1)` Compound Root & Forwarding Traps

### T1. Misusing `inout = state(...)` instead of zero-slot `inout?` shadows `default_*` props
- **Trap**: Declaring `inout selected: K? = state(null)` or `inout open: Bool = state(false)` on a compound Root and forwarding via `value <=>? selected` allocates a local backing slot initialized to `null`/`false`. When the caller omits the binding, `<=>?` supplies that backing slot instead of `ValuePort::Local`, so headless `default_selected` / `default_open` / `default_expanded` is silently ignored. (Bare `inout x: T = expr` and initializing `inout?` are hard errors `E414` in Freeze B.)
- **Rule**: Any compound Root exposing `default_*` MUST declare **zero-slot pure-relay `inout?`** (no initializer; `Bool?` does not silently coerce to `Bool`) and forward directly via `<=>?`. Reserve `inout x: T` for required controlled ports (`<=>`) and `inout x: T = state(expr)` strictly for components that own their own uncontrolled state.
- **Verification**: Mount the real registry component (not bare `headless::*`) in both source and `.fretb` bundle with: (1) omitted binding + non-first `default_*`, (2) read-only `:` binding, and (3) two-way `<=>` binding.

### T2. Missing controller event forwarding on compound Roots
- **Trap**: Wrapping `headless::*` inside a compound Root without declaring or forwarding every semantic event (`close`, `change`, `dismiss`, `select`, `submit`, `reorder`) makes sub-primitives like `TabsClose` or custom close actions silently dead while raw headless tests still pass.
- **Rule**: Diff `fret docs headless::<Controller>` events against the compound Root and forward them concisely with `export on { close, change, dismiss }` (or explicit `event` + `on <ev>(...) => emit self::<ev>(...)` when transforming payloads). Exercise sub-primitives (click, keyboard, middle-click, shortcut) through the real registry Root.

### T3. Wrapper slots swallowing default fallbacks
- **Trap**: Re-declaring bare `slot` inside a wrapper component that forwards to an inner component overrides the inner slot with an empty body when the outer caller omits content.
- **Rule**: Always forward slots with `export slot` / `export slot { outer = inner }` (wildcard `*` forbidden) or delegate with `fill [inner] => slot [outer]` so omitted caller fills preserve the inner component's default fallback.

### T4. `hit: .opaque` truncating ancestor `PseudoState::HOVERED`
- **Trap**: `hit: .opaque` (`PointerFilter::Stop`) blocks `HOVERED` propagation to ancestor controllers (for example, breaking `Carousel` autoplay pause-on-hover when placed on `CarouselItem`).
- **Rule**: Omit `hit: .opaque` (keep default `PointerFilter::Pass`) on non-trigger item/slide containers whose ancestor observes `HOVERED`. When child buttons legitimately use `hit: .opaque`, also check `control.parts` `HOVERED` inside the parent controller.

### T5. Non-generic `RowKey` props & `E207` symbol collisions
- **Trap**: Typing compound roots/items as `RowKey?` breaks typed `String`/`Int`/`u64` two-way bindings (`E205`). Naming item primitives identically to existing config structs (`BreadcrumbItem`, `StepperItem`) triggers `E207`.
- **Rule**: Genericize keyed roots and items with `<K>` (`inout value: K?`, `value: K`) and audit existing module exports before naming compound sub-components.

### T6. `provide` scope missing sibling default consumers
- **Trap**: Placing `provide variant_ctx: resolved` inside an inner child container leaves sibling slots (such as a default `TabsIndicator` beside the trigger `flow`) reading stale Root context and zero motion duration.
- **Rule**: Keep variant/motion configuration single-source-of-truth on the Root, or place `provide` on the lowest common ancestor enclosing every consumer.

### T7. Inverted surfaces, High Contrast selected chrome, low-contrast fills & clipped outer corners
- **Trap (Ink & Fill Contrast)**: Passing explicit hard-coded caller colors (`color: $AppTokens.text.primary`) into an inverted container (`bg: $AppTokens.text.primary`, such as `TooltipContent`) overrides rendered-host typography inheritance and yields 1:1 invisible ink. High-contrast selected segmented tabs (`bg: accent.primary` white) leave muted child icons (`#D4D4D4`) at ~1.48:1. Subtle elevated fills (`#F5F5F5` on `#FFFFFF` = 1.09:1) vanish on default cards.
- **Trap (Rounded `overflow: .clip` chopping square child borders)**: Putting `radius: $AppTokens.radius.md` + `overflow: .clip` on a borderless joined container (`ToggleGroupRoot`, `ButtonGroup`) while child items paint square (`radius: 0dp`) 4-sided borders or square `inset` box-shadows slices all 4 outer corners cleanly off into diagonal corner gaps!
- **Rule**: Rely on Freeze B rendered-host `NodeTypographySlots` inheritance (`color: .inherit`, `bg: .transparent`) so post-LUT `SlotSurfaceContract` verifies contrast against the real host backdrop, plus `provide inverted_surface: true` for nested `Kbd`; switch HC selected sub-controls to `text.on_accent` + inverted focus ring; use paint-domain `radius: .concentric` / `.parent_radius`, logical edge-pair radii (`radius_start`/`radius_end`/`radius_top`/`radius_bottom`), and pure `@item_group` (`.first_item`/`.last_item`) on joined strips instead of `-1px` border-clip hacks. Inspect zoomed-in 4-corner renders visually and assert all 4 outer corner arcs in GPU tests.

---

## B. Headless Controller Lifecycle, `@wire` Ownership & Delegation Traps (`fret-base`)

### T8. Visual-part isolation (`@wire` separation) & nested same-kind controller ownership
- **Trap**: Freeze B decouples headless wiring (`@wire(headless::<Controller>::<Role>)`, `wraps headless::<Controller>::<Role>`) from visual/Mod `as export part` so display components (`Card`, `FramePanel`, `Alert`, `Badge`) can no longer hijack enclosing controllers via visual part names. However, **nested same-kind controllers** (e.g., `Tabs` inside `Tabs`, `Menu` inside `Menu`, `Accordion` inside `Accordion`) still share the same `ControllerTypeId`, and filtering nested wires only in duplicate detection or projection leaves **candidate-tree staging (`Destroy`), mount lifecycle (`Release` -> `SubtreeBindings::Suspend`), activation/keyboard navigation, or retained-node ownership exit** broken.
- **Rule**:
  1. Never rely on `as [export] part` for controller behavior — bind every structural role explicitly via `@wire(headless::<Controller>::<Role>)` or `wraps headless::<Controller>::<Role>` across all 50 canonical controllers.
  2. For nested same-kind controllers, compute **top-level structural ownership** once and apply that exact owned set uniformly across: candidate staging (`Destroy`), mount lifecycle (`Release`/`Keep`), duplicate detection, projection, activation, keyboard nav, and ownership-exit cleanup (track previously owned `OccupantId`s and revoke `control_hidden`, semantics, and logical focus on live nodes that exit ownership without touching nodes re-owned by another controller).

### T9. `Display::Contents` wrapper delegation — stale targets, dual ownership & leaked focus mode
- **Trap**: When a `Display::Contents` wrapper delegates to an inner `Button`, `HoldButton`, or raw focusable:
  - Swapping or toggling the child (`if` branch, `display`, `disabled`, `focusable`) without re-syncing the parent controller leaves stale `wrapped_*`, `labelled_by`, and `focus_order`.
  - Owner checks written as `cached || live_dfs` accept two targets at once.
  - Revoking a raw focusable without calling `tree.set_control_focus_mode(node, None)` leaks `FocusMode::All` permanently.
- **Rule**: Re-sync ancestor `Disclosure` / `ToggleGroup` / `Menu` controllers on `MountDelta` (`dirty_parents`, `spawned`, `removed`, `parts_changed`, `props_changed`, `sessions_reset`); compute one canonical target, revoke old targets first (including `set_control_focus_mode(node, None)` and controller retirement), then project the new target.

### T10. Cross-control pseudo-state, stale `INVALID`, inherited `DISABLED` & gesture credentials
- **Trap 1 (Reserved pseudo-state clobber)**: Overwriting a wrapped child controller's reserved state (e.g., `ToggleGroupItem` setting `P::CHECKED` on wrapped `HoldButton`, which reserves `P::CHECKED` exclusively for `ready` double-confirm). Keep group selection on the wrapper `item` + child `semantics.pressed`.
- **Trap 2 (Feedback-loop stale `INVALID`)**: Reading previous-turn `tree.pseudo_state(root/wrapper).contains(P::INVALID)` during `sync_*` before the parent's `project()` clears it pins errors after controlled receipt recovery. Derive validity from current-turn controller state + duplicates + `authored_semantics`, or sync children after parent `project()`.
- **Trap 3 (Pinned inherited `DISABLED`)**: Copying effective `P::DISABLED` onto child indicators/dots (`radio_indicator`, `radio_dot`) pins `DISABLED` even after an enclosing disabled container re-enables. Let `fret-core` inherit `DISABLED` naturally and only project non-inherited causes (such as duplicate keys).
- **Trap 4 (Unbound gesture credentials)**: Space-press / Hold gestures that only verify child `NodeId`/generation can commit to a new `item_key` (`A -> B`) if the wrapper rebinds mid-gesture. Record `(delegating_control, wrapper_occupant, item_key / binding_generation)` or cancel active child gestures whenever wrapper key, target, or parent changes.

### T11. Premature hover-suppression reset
- **Trap**: Clearing `hover.suppressed` inside `reconcile_interest` / `prune_stale_interest` before focus interest updates causes `Escape` (which sets `focus_visible = true`) to reopen a `HoverCard` in the same event.
- **Rule**: Reconcile both pointer and focus interest first, and clear `hover.suppressed` only afterward.

### T12. Compiler wire table & visual projection table drift
- **Trap**: Adding a newly projected native wire role in `fret-base` without updating `crates/fret-compiler/src/hir/wire_table.rs` (the 50-controller canonical wire schema, `projected: true`) and `crates/fret-compiler/src/hir_lint/projection.rs` causes false `unprojected_control_pseudo` lint warnings or loader `WireAttachment` rejections.
- **Rule**: Update `wire_table.rs`, `fret-loader/src/wire.rs`, and `hir_lint/projection.rs` in the same change as any new `fret-base` role projection.

---

## C. Performance, Kinematics & GPU Verification Traps

### T13. Steady-state per-frame `0 B` vs pragmatic discrete-event allocations
- **Hard red line (continuous per-frame paths MUST be `0 B`)**: Idle ticks, active animation / spring / drag / scroll / hold frames (e.g., `HoldButton` progress frames rebuilding a `FxHashSet` via `selection_keys()`), `paint()` / `DrawList` emission, canvas pan/zoom, and virtualized scroll frames — critical for 120 Hz Game HUD tail latency and single-threaded WASM heaps.
- **Pragmatic boundary (discrete events & structural syncs)**: One-off clicks, keyboard Arrow presses, and mount/structural syncs should stay waste-free (avoid gratuitous `.clone()` before `mem::replace` or unnecessary `HashSet` builds; cover common small sizes with `SmallVec`), but **must NOT** bloat every idle widget struct with persistent scratch buffers or convoluted lifetime gymnastics merely to eliminate a rare ~100 B heap spill on a >8-item discrete keypress.
- **Verification**: Measure `0 B` on quiescent frames AND continuous active interaction frames (e.g., mid-hold `HoldButton` ticks, drag/scroll/spring advance, `paint()`), across both source and `.fretb` bundle mounts.

### T14. Hollow GPU, rotation, wake & contrast assertions
- **Radians vs degrees**: `Transform2d.rotation` is stored in **radians** (`std::f32::consts::PI`), never degrees (`180.0`).
- **WakeDemand ordering**: Call `admit_anim_frame_requests` at **frame start** and assert `WakeDemand::Parked` at **frame end** (calling `admit` immediately before checking hides pending redraw leaks).
- **Motion proof**: Assert an **intermediate animated frame** (e.g., mid-glide `TabsIndicator` / `PaintFlip`, 6-frame filmstrip) plus instant snap under `prefers_reduced_motion` — never only final settled bounds.
- **Pixel contrast proof**: Sample **blank interior fill vs background** and **indicator dot center vs ring (`>= 4.5:1`)**, excluding text and anti-aliased edges; whole-bbox min/max lets label text mask missing selection fills or dots.
- **End-to-end mount**: Always test through the real registry component in both source and `.fretb` bundle, including controlled reject -> cancel -> external correction -> retry accept and multi-seat isolation.

---

## D. Interactive Press, Live Single-Turn Redraw, Polarity & Discoverability Traps

### T15. Controller `PointerLease::claim` wiping `PseudoState::ACTIVE` (`.pressed`)
- **Trap**: Calling `PointerLease::claim` / `claim_pointer` / `claim_with_options` on `PointerDown` replaces `fret-core`'s implicit `CaptureMode::Pointer` (`press: Some(...)`) with a controller capture (`press: None`). Because `refresh_pressed_pseudo` only inspected `capture.press`, step/hold buttons (`DragNumber` `decrease`/`increase`), slider thumbs (`Range`), scrub inputs (`ScrubNumber`), and triggers (`Select`, `MenuBar`) immediately lost `PseudoState::ACTIVE` (`.pressed`) on the same `PointerDown` frame before painting. (Note: Freeze B safe leaf defaults now resolve `HitMode::Auto -> .none` automatically on `icon` and `image` leaves without pointer `on` handlers, preventing decorative icons from stealing clicks.)
- **Rule**: Use `PointerLease::claim_pressed` / `claim_with_options_pressed` / `claim_pointer_pressed` (and `transfer_capture_preserving_press` + `clear_visual_press` once a drag moves away) for press/hold/drag buttons and triggers so `Capture.visual_press` retains `PseudoState::ACTIVE` cleanly until release, leave, cancel, or disable. Always set `hit: .opaque` + `cursor: .pointer` on stepper/trigger buttons, with instant `0ms` pressed transitions in Tier 3.1 (`when .pressed`) and clearly perceptible hover + pressed surface/ink deltas across Light, Dark, and High Contrast.
- **Verification**: Run the 3-State Interactive Feedback Oracle (`ux_ratchets.rs` + headless `fret-base` tests): assert `HOVERED == true` + real GPU pixel diff vs rest, `ACTIVE == true` after controller capture claim + real GPU pixel diff vs hover, and clean state update + `ACTIVE == false` on `PointerUp`.

### T16. Single-turn live presentation & exiting-popup projection freezes
- **Trap**: Multi-step `step_headless()` loops (e.g., advancing `0ms` then `+200ms` with manual pending-publication checks) mask single-turn redraw and projection bugs. Specifically, `Collection::project` returned early when `self.exiting` was set by `PopupMotionSkin`'s `100ms` exit animation — skipping trigger-bar `value_label`, `clear`, and `chips` updates on Frame 0 — and when `P::EXITING` cleared after the animation ended, nothing reconciled `end_exit` until an unrelated event (~1s later).
- **Rule**: Never freeze trigger-bar / outside-popup parts (`value_label`, `clear`, `chips`, single-select `Combobox` inline input) under `self.exiting`; freeze only nodes `within(tree, node, content)`. Track exiting collections so `end_exit` + projection reconcile automatically the frame `P::EXITING` clears.
- **Verification**: Run the Real Single-Turn Live Presentation Oracle in `fret-host` strictly honoring `HostSessionDriver::input_effects` (`PlatformEffect::RequestRedraw`) and `WakeDemand` with **0ms artificial timer advance**, asserting updated `value_label` / checked / closed state is painted on Frame 1 and `WakeDemand::Parked` holds once motion settles.

### T17. Dark & Light segmented pill elevation polarity (`selected_pill_luma > tray_luma`)
- **Trap**: Reusing a dark card surface (`surface.raised = #171717`) for selected segmented pills inside a lighter dark-mode tray (`surface.elevated = #262626`) turns the active tab/segment into a sunken dark pit that is darker than both the tray and unselected hover (`#2E2E2E`).
- **Rule**: Follow `shadcn/ui` v4 polarity: the active segmented pill MUST read as elevated above the tray in **both** Light (`#FFFFFF` over `#F5F5F5`) and Dark (`surface.tab_active = #323232` with crisp `border.tab_active = #454545` over `#262626` tray; High Contrast `accent.primary` with `text.on_accent` ink). Wire the dedicated `surface.tab_active` / `border.tab_active` tokens consistently across both legacy and compound `Tabs` and `SegmentedControl`.
- **Verification**: Assert real GPU interior luminance `selected_pill_luma > tray_luma` in BOTH Light and Dark themes across `Tabs`, `TabsRoot`, `SegmentedControl`, and `SegmentedControlRoot`.

### T18. Border-to-text clearance & resting discoverability on resize/drag handles
- **Trap**: Declaring `border_start_width > 0` with `pad_start: label_indent` (default `0dp`) causes glyphs (e.g., Studio `PropertyRow` `"Exposure"`) to collide directly with the left override bar. Declaring narrow (`w: 8dp`, or `1px + 2 * 3.5dp = 8dp`) or transparent-at-rest resize dividers (`data_table_resize`) forces blind pixel hunting.
- **Rule**: Every container with a visible inline-start border hosting start-aligned text MUST maintain a non-zero start padding floor (e.g., `pad_start: label_indent + $StudioTokens.space.sm`). Every resize/drag handle (`cursor: .col_resize` / `.row_resize` / `.ew_resize` / `.ns_resize` / `.grab`) MUST provide at least `10dp`–`12dp` effective hit extent (`size + 2 * hit_slop >= 10dp`) and a subtle resting visual hairline/grip indicator that brightens clearly on `.hover` and `.pressed`.
- **Verification**: Enforced permanently by post-LUT `hir_lint` rules `border_start_text_clearance` and `resize_handle_discoverability`, backed by RTX 4090 GPU clearance (`>= 4px` clean gap) and resting/hover/pressed resize-divider pixel assertions.

---

## E. Freeze B Wire Slot & Scroll-Padding Partition Traps

### T19. Overriding a wired slot fallback (e.g. `fill viewport`) without explicit `@wire` & cross-component `slot_controllers` mismatch
- **Trap**: A host component wrapping `headless::ScrollArea` (such as `VirtualListScrollHost` or `StudioScrollArea`) places `@wire(headless::ScrollArea::Viewport)` inside its `slot viewport` fallback. When a caller overrides `fill viewport(...) { scroll_view(...) }`, the fallback (and its `@wire`) is replaced — leaving `ScrollArea` without its required `Viewport` wire unless the caller attaches `@wire(headless::ScrollArea::Viewport)` explicitly (visual `as export part viewport` does NOT wire the controller). Conversely, placing an incompatible controller's `@wire` inside a slot owned by another controller fails cross-component `slot_controllers` verification with `E205`.
- **Rule**: Whenever overriding a slot that owns a headless controller role (`fill viewport`, `fill trigger`, `fill content`), attach the exact `@wire(headless::<Controller>::<Role>)` (or wrap a compound sub-primitive with `wraps headless::<Controller>::<Role>`) on the replacement node, and keep any nested controller root cleanly wrapped so `slot_controllers` boundaries remain unambiguous across `fill ... => slot` delegations.
- **Verification**: Verify both default fallback and custom `fill viewport` mounts in source and `.fretb`, ensuring `ScrollArea` scrollbar tracking, keyboard scrolling, and `AttachmentCompatibility` hot reload succeed with zero `E205` diagnostics.

### T20. Outer-padded scroll shells clipping borders at fractional DPI (use `...root<Layout - pad>`)
- **Trap**: Putting `pad > 0` on an outer popup/overlay shell (`PopoverContent`, `DialogContent`, `SelectContent`) around a flush `pad: 0` inner `scroll_view` places child borders and focus rings directly on the scroll clip seam, triggering fractional-DPI (`1.25×`/`1.5×`) border slicing or spurious scroll.
- **Rule**: Use Freeze B disjoint root partitioning (`...root<Layout - pad, Paint, Motion>` on the outer shell + explicit `pad` forwarded to the inner scrolled content container) so caller `pad` overrides work cleanly while keeping child borders and focus rings inside the scroll clip. Enforced by `scroll_viewport_padded_outside` (`hir_lint`) and `ZeroSpuriousScrollOracle` / `ZeroFlushClipOracle`.
