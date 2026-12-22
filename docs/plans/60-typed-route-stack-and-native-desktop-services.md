# Plan 60: Typed Route Stack & Native Desktop Platform Services

> **Status**: **Completed** (`P60-W1A`, `P60-W1B`, `P60-W2A`, `P60-W2B`, and independent adversarial audit round 1 closing all 8 P1 and 17 P2 findings merged to `main`; Apple Silicon macOS headless verification and Windows/WASM/Linux cross-checks passed).
> **Scope**: Deliver Option A Typed Route Stack / Navigation (zero `@fret(1)` DSL syntax changes, zero `.fretb` ABI changes) with atomic `PreparedNavigation<R>` transactions, `DraftRevision` continuous-dirty invalidation, `reconcile_routes`, transactional `DataStore` projection rollback, hostless `RouteHost<R>` / `RouteBranches<K, R>` / `RouteLimits`, native Mouse Back/Forward & composable game `ActivatableStack::dispatch_cancel_with`, plus safe `#![forbid(unsafe_code)]` cross-platform desktop platform services (`NativeFileDialogProvider`, lazy Clipboard/Drag MIME negotiation, cross-monitor IME verification) closing real-world downstream pain points in Nara.

---

## Architecture Decision — Option A (Route Stack Cross-Framework Crucible)

Benchmarked against TanStack Router, SwiftUI `NavigationStack`, Flutter `GoRouter`/`StatefulShellRoute`, GPUI `gpui-router`/`gpui-navigator`, Dioxus Router, and Slint, and verified through independent Gemini ↔ Codex adversarial counterexample review:

- **Zero `@fret(1)` DSL change, zero `.fretb` ABI expansion.** Authoring reuses `export enum`, `export struct`, `extern readonly`, typed `action`, `@shortcut`, and keyed singleton `for page in [nav] key page.entry { match page.route { ... } }`.
- **Entry identity separated from route value.** `NavigationEntryId` isolates repeated visits to the same route/payload (`Profile(42) -> Profile(42)`) via `InlineLoopKeyStack` and the Survivor Map.
- **Default `BackPolicy::Pop`** with opt-in `.with_back_policy(BackPolicy::History)` for Studio/Inspector forward-history workflows; retained per-tab stacks with opt-in bounded focus and scroll snapshots (opt-in keep-mounted via existing `Tabs` lifecycle).
- **Host-owned `LeaveGuard` & opaque `PendingLeaveReceipt`.** `NavigationGuardToken` never crosses into `.fret` DSL or untrusted UI/Mods; continuous edits to an already-dirty draft (`DraftRevision`) invalidate open confirmations cleanly.
- **Adapter first, evidence-driven outlet.** Ship `RouteHost<R>` + `RouteBranches<K, R>` with real App (`settings-starter`), Game (`fret-game` Pause/Inventory), and Studio/Nara Undo consumers before evaluating whether shared interaction contracts justify elevating `headless::NavigationOutlet`.

---

## Plan 60 Wave Roadmap

| Tier | Wave | Focus Area | Key Deliverables | Status |
| --- | --- | --- | --- | --- |
| **A** | **P60-W1A** | Core Atomic Navigation, Transactional Projection & Hostless `RouteHost` | `DraftRevision`, `PreparedNavigation<'a, R>` / `NavigationPreparation<'a, R>`, `reconcile_routes` (`RouteValidity` / `InvalidRoutePolicy`), `BackPolicy` / `BackDisposition`, `UiTree::find_unique_by_key`, `DataStore::try_publish_projection[_flush]` rollback, hostless `fret-base` `RouteHost<R>` / `RouteBranches<K, R>` / `RestorePolicy` / `PendingLeaveReceipt` / `RouteLimits`, 6 mandatory counterexample regressions + 16-seed 8,192-step stateful oracle + 0-alloc idle check | **Done (Merged)** |
| **A** | **P60-W1B** | Native Back/Cancel Arbitration & Safe Desktop Platform Services | `PointerButton::{Back, Forward}` in `fret-core` + `fret-host`, `ActivatableStack::dispatch_cancel_with` in `kits/fret-game`, `#![forbid(unsafe_code)]` built-in `NativeFileDialogProvider` (Windows `winsafe` COM `IFileOpenDialog`/`IFileSaveDialog`, Linux `zbus` Portal `FileChooser`, macOS `objc2-app-kit` `NSOpenPanel`/`NSSavePanel` replacing Nara's PowerShell shim), `ClipboardService` format probing / multi-representation offers & external drag MIME negotiation, cross-monitor multi-DPI IME candidate positioning regressions | **Merged (native smoke tests pending)** |
| **B** | **P60-W2A** | Settings and lifecycle regressions | Settings push, Back, draft consent and restoration (S1), Undo invalidation (S3), reload survivors (S4), Mod/ABI guards and navigation fuzz target (S5) | **Merged** |
| **B** | **P60-W2B** | Game menus and desktop Back | [Split-screen Pause, Inventory, Map and Audio](../../kits/fret-game/tests/suite/pause_routes.rs) (S2), shared `@flip` flight and reduced motion, [Mouse Back](../../examples/settings-starter/tests/settings/mod.rs) (S1), [best practices](../best-practices.md) and authoring skill parity and replay | **Merged** |

The local suite covers Cancel arbitration (E06), retired seat rejection (E07) and
shared element motion (E12). Headless Apple Silicon macOS verification (`cargo clippy -p fret-core -p fret-base -p fret-host --all-targets -- -D warnings`, `fret-host` unit/platform_services suites, and `kits/fret-game`) passed with zero warnings and zero failures. Interactive native OS file dialog presentation remains a manual desktop smoke check.

---

## Enforced Acceptance Gates (`E01–E16`)

- **E01–E05**: Plan 40 history semantics parity, atomic publication rollback (`rejected_replace_preserves_history_projection_and_pending`), no stale confirmation across continuous dirty edits (`editing_an_already_dirty_draft_invalidates_confirmation`), distinct page sessions on identical repeated push (`same_route_and_payload_push_creates_distinct_page_sessions`), and unambiguous scoped focus/scroll restoration (`duplicate_focus_keys_never_restore_to_the_wrong_occupant`).
- **E06–E09**: Exactly-once Back arbitration across IME/overlay/route/game-layer, multi-seat isolation & retired-seat rejection (`retired_seat_cannot_restore_or_confirm_for_reused_seat`), domain Undo invalidation preserving surviving entry identity, and reload survivor receipt validation (`surviving_node_with_reset_event_route_rejects_old_confirmation`).
- **E10–E16**: Zero-trust Mod isolation (no token/force/guard-write exposure), monotonic `RouteLimits::tighten()`, `@flip` hero handoff & reduced motion, 0 steady-state heap allocations when idle, frozen `.fretb` v1 ABI, authoring checks, and `tools/check_boundaries.py` + `tools/check_package.py` + macOS `remote-verify` verification.
