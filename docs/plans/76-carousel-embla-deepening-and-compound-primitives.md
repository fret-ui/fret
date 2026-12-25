# Plan 76: Carousel Embla-Grade Deepening + Compound Primitives

## Status

- **Priority**: P1
- **Status**: Completed (Merged to `main`)
- **Scope**: Upgrade `fret-base`'s headless `Carousel` controller with an Embla-grade continuous track physics engine (dual-mode via optional `carousel_track` part, zero `fret-core` or `fret-loader` changes) and ship 10 zero-boilerplate `@fret_ui/app` compound primitives (`CarouselRoot`, `CarouselContent`, `CarouselItem`, `CarouselPrevious`, `CarouselNext`, `CarouselDots`, `CarouselDot`, `CarouselStatus`, `CarouselAutoplayToggle`, `CarouselThumb`) while preserving 100% backwards compatibility for the discrete `Carousel(...)` facade and existing GPU goldens.
- **Authoritative References**: [Compound Primitives Roadmap](../compound-primitives-roadmap.md), [ADR-0027 (Compound Primitives)](../adr/0027-compound-primitives-over-frozen-v1.md), [ADR-0012](../adr/0012-skin-agnostic-controls.md), [Core Contracts](../contracts.md), [Component Craft Standards](../component-craft-standards.md)

## Problem Statement

Prior to Plan 76, `fret-base::Carousel` operated exclusively as a discrete visibility switcher (`set_control_hidden(slide, !active)`), leaving four concrete gaps relative to dedicated carousel libraries (Embla Carousel):

1. **No continuous track physics or live pointer tracking**: Drags waited for pointer release to snap discretely, with no 1:1 finger tracking, no interruptible mid-flight spring catch, no `rubber_band` overscroll resistance, and no `drag-free` momentum coasting.
2. **No geometric snap alignment or peeking layouts**: Multi-slide peeking (`align: .start | .center | .end`), variable-width slides, and `contain-scroll` edge clamping were unsupported because inactive slides were hidden from layout.
3. **No seamless visual infinite loop**: Wrapping jumped instantaneously from the last slide back to the first without boundary slide repositioning (`ScrollLooper` + `SlideLooper` + shortest modular path).
4. **Config-only facade authoring**: `@fret_ui/app` exposed only a monolithic `Carousel(slides: ...)` facade without composable compound primitives or native two-carousel thumbnail synchronization.

## Architecture & Deliverables

### Seam 1: Dual-Mode Embla Engine in `fret-base` (Zero `fret-core` / `fret-loader` Changes)
- **Optional `CAROUSEL_TRACK` part** (`PartId("carousel_track")`, `PartPlacement::DescendantOf("viewport")`, `Count::ZeroOrOne`) and **`CAROUSEL_THUMB` part** (`PartId("carousel_thumb")`, `Count::ZeroOrMore`):
  - When `CAROUSEL_TRACK` is absent, `Carousel` preserves 100% legacy discrete `set_control_hidden(slide, !active)` behavior (and never collides with nested presentation `track` parts such as `ProgressBar`).
  - When `CAROUSEL_TRACK` is present, all slides stay laid out inside the clipped `viewport`, off-viewport slides are marked semantically/keyboard `inert` while remaining painted, and `Carousel` drives live visual + hit-testable transforms via `UiTree::lease_motion_sample(node, MotionProperty::TranslateX | TranslateY)` and `write_leased_motion_sample`.
- **New controller properties**: `snap-align` (`AnchorAlign`: `.start` | `.center` | `.end`, keeping legacy `align:` flex-item alignment intact on `carousel` roots), `drag-free`, `drag-free-snap`, `contain-scroll` (default `true`), `skip-snaps`, `stop-on-interaction`, `stop-on-last`, `spring-response` (default `0.34`, clamped `[0.08, 1.5]`), and `page-prefix`.
- **Projections & read-only scalar outputs**:
  - Root attrs: `data-can-prev`, `data-can-next`, `data-loop`, `data-align`, `data-settling`.
  - Slide attrs: `data-in-view` from live geometric viewport overlap in track mode (or `active` in discrete mode).
  - Dot projection: expands pseudo mask with `P::SELECTED` (`current`) so skins and `@visual_from(&dot, .selected)` style active pills/thumbs declaratively.
  - Read-only scalar outputs `page_count: Int`, `can_prev: Bool`, `can_next: Bool` wired through `fret-data` (`descriptor.rs`), `fret-compiler` (`nodes.rs`), and `fret-base` (`value_outputs.rs`).
- **Track physics & seamless infinite loop**:
  - Dirty-checked untransformed `content_bounds(viewport)` + `bounds(slide)` measurement into inline `SmallVec<[f32; 16]>` (`0 B` steady-state).
  - RTL-aware alignment (`Start` / `Center` / `End`), `contain-scroll` clamping, 1:1 `DragSpring::begin_drag_at` mid-flight catch, `rubber_band` overscroll rebound, `drag-free` coast + optional `drag-free-snap`, `skip-snaps` velocity projection, and single release `ControlEvent::Commit`.
  - Seamless visual `loop` guarded by `can_loop` (`content_span - max_slide_size >= view_size - 0.5 && slide_count >= 2`), graceful fallback to clamped bounds when content is shorter than the viewport, cushioned `ScrollLooper` wrap shifting `pos` and `target` together by `±loop_span`, minimal `SlideLooper` boundary leases (`SmallVec<[LoopSlideLease; 8]>`), shortest modular `shortcut()`, and full lease release on detach / mode switch / orientation change.
  - `reduced_motion` instant spring snap + autoplay pause; `WakeDemand::ContinuousFrame` only while spring is unsettled, `OneShotDeadline` for autoplay once settled, and `Parked` when settled and idle/paused.

### Seam 2: `@fret_ui/app` Compound Primitives & Story
- **`registries/fret-ui-app/src/components/carousel.fret`** (+ mirror in `kits/fret-ui-assets/assets/fret-ui-app/src/components/carousel.fret`):
  - Preserves `CarouselSlide` and legacy `Carousel(...)` facade untouched.
  - Exports 10 compound primitives: `CarouselRoot`, `CarouselContent`, `CarouselItem`, `CarouselPrevious`, `CarouselNext`, `CarouselDots`, `CarouselDot`, `CarouselStatus`, `CarouselAutoplayToggle`, and `CarouselThumb`.
  - Provides lexical contexts (`orientation`, `gap`, `slides_per_page`, `page`, `page_count`, `autoplay`) from `CarouselRoot` so child primitives compose with zero boilerplate.
- **`registries/stories/src/app/compound_carousel.fret`** (+ mirror in `kits/fret-ui-assets/assets/fret-ui-stories/src/app/compound_carousel.fret`):
  - Showcases centered looping with peeking + autoplay toggle + pill dots, drag-free multi-slide momentum strip, vertical carousel, and main + synchronized thumbnails over one shared `state page: Int`.

### Seam 3: Comprehensive Verification (`crates/fret-base/tests/controls/carousel_embla.rs`)
- Covers discrete backwards compatibility, continuous track drag + spring settle + mid-flight catch, `rubber_band` overscroll rebound, `drag-free` + `drag-free-snap` + `skip-snaps`, `align` + `contain-scroll` with variable-width items, seamless infinite `loop` + `can_loop` fallback, `data-in-view` + read-only outputs (`page_count`, `can_prev`, `can_next`), `stop-on-interaction` / `stop-on-last` / `reduced_motion` / RTL, two-carousel thumbnail sync, `WakeDemand::Parked`, and `0 B` steady-state allocations.

## Acceptance Criteria

1. Existing discrete `Carousel` tests and legacy `Carousel(...)` facade pass with zero regressions and zero golden churn.
2. Track-mode `Carousel` satisfies all Embla physics invariants (1:1 drag, mid-flight catch, rubber-band, `drag-free`, `drag-free-snap`, `skip-snaps`, `align`, `contain-scroll`, seamless `loop` + `can_loop` degradation, RTL, `reduced_motion`, `stop-on-interaction`, `stop-on-last`).
3. Settled carousels report `WakeDemand::Parked`, release unused loop leases cleanly, and allocate `0 B` in steady-state frames.
4. All 10 compound primitives and `@story("app.compound-carousel")` compile cleanly with zero warnings/lints and match byte-for-byte in `kits/fret-ui-assets/assets/`.
