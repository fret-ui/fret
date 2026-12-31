# ADR-0026: Platform Adapter Layer, OS IME Boundaries, and Cross-Platform Menu Policy

- **Status**: Accepted (updated 2027-01-01 for complete 3-OS native isolation, menu bar & IME parity baseline)
- **Date**: 2026-12-23

## Context and Decision Drivers

- Weasel can send IME messages synchronously during an IMM32 call. The
  winit-win32 beta.5 IME update path holds its window mutex across those calls,
  so a reentrant window procedure can deadlock the UI thread.
- Text Services Framework (TSF) needs a second UTF-16 document mirror, COM
  `ITextStoreACP` focus associations, lock scheduling, and reconciliation on
  every edit. Production Rust desktop UI peers such as GPUI likewise target
  isolated IMM32 on Windows (`WM_IME_STARTCOMPOSITION` / `WM_IME_COMPOSITION` /
  `ImmGetCompositionStringW` / `ImmSetCompositionWindow` /
  `ImmSetCandidateWindow`) without a TSF text store.
- Native OS menus have asymmetric desktop conventions: macOS treats the top
  screen `NSApplication.mainMenu` (`NSMenu`) as an OS-level contract, whereas
  Windows lacks an official dark-mode API for classic Win32 `HMENU` top bars
  and Linux global menu protocols are fragmented across GNOME/KDE/Wayland.
  Modern GPU-rendered desktop apps (GPUI/Zed, VS Code, Figma, Blender) keep
  macOS on native `NSMenu` while rendering themed client-area menu bars on
  Windows and Linux.
- The native window host needs safe, non-reentrant Rust interfaces with the same
  retained input and command-projection contracts as embedded and headless hosts.

## Decision Outcome

Place all raw OS bindings in per-OS crates under `platform/` (`fret-platform-windows`,
`fret-platform-macos`, `fret-platform-linux`). Platform crates never depend on
internal Fret crates (`crates/` or `kits/`): `fret-host` depends unidirectionally
on the active OS adapter, owns window/surface/revision state and command routing,
and retains `#![forbid(unsafe_code)]`. `fret-platform-linux` also keeps
`#![forbid(unsafe_code)]`, while `fret-platform-windows` and `fret-platform-macos`
isolate and audit every unsafe OS call behind `unsafe_op_in_unsafe_fn = "deny"`
and expose safe, non-reentrant Rust APIs. The `ffi/` layer owns outward C ABI
exports.

### Complete 3-OS native isolation

No raw OS crate (`objc2`, `objc2-app-kit`, `objc2-foundation`, `kqueue`,
`windows`, `windows-sys`, `windows-registry`, `winsafe`, `clipboard-win`,
`wl-clipboard-rs`, `x11rb`, `zbus`) may appear in any dependency section
(normal, build, dev, target-gated, or renamed) of `crates/fret-host/Cargo.toml`:

- **macOS (`platform/fret-platform-macos`)**: Owns AppKit `NSTextInputClient`
  IME, `NSMenu` global/context menus, `NSOpenPanel`/`NSSavePanel` file dialogs,
  `NSPasteboard` MIME clipboard (typed `ReadError`, `autoreleasepool`),
  accessibility/environment queries, lock-key state, logical desktop monitor
  work areas & `isFlipped()` drop hit-testing, window chrome/focus helpers, and
  optional `kqueue` atomic-save watching (`hot-reload` feature with 500ms
  bounded `fret-reaper`).
- **Windows (`platform/fret-platform-windows`)**: Owns Win32 IMM32 IME
  subclassing, COM STA file dialogs, `clipboard-win` MIME formats,
  `windows-registry` preferences/text-scale queries, lock-key queries,
  non-reentrant TLS thread-timer primitives for `ModalRedraw`, monitor work
  areas, process helpers, and window chrome/drop helpers.
- **Linux (`platform/fret-platform-linux`, `#![forbid(unsafe_code)]`)**: Owns
  opaque X11 session/RandR/CRTC/drop queries, persistent Wayland/X11
  `MimeClipboard` (16-INCR cap and 500ms bounded `fret-reaper`), Wayland
  surrounding-text clipping, and `zbus` XDG Portal preferences & `FileChooser`
  with wakeable `PortalCancelToken` and unique-owner `Close`.

Mechanical boundaries in `tools/check_boundaries.py` enforce all three
invariants continuously: raw OS crates are forbidden in `crates/fret-host`,
raw OS dependency types cannot leak into `platform/*` public APIs, and host
concurrency hygiene (no blocking `Drop::join()` or `.lock().ok()`) applies to
both `crates/fret-host` and `platform/*`.

### OS IME parity baseline

Use one IMM32 connection per HWND on its owning UI thread in
`platform/fret-platform-windows`. A window subclass queues stamped preedits,
results, and cancellation notifications. Native calls run without holding the
winit window mutex or borrowing the event queue. The adapter positions
composition and candidate windows in physical client pixels.

The host validates the window, editor identity, session, and document revision
before delivery. Built-in and custom editors receive the same text requests.
Complete conversion and drain results before changing focus to another pane.
A blocked or rejected session cancels conversion and discards queued packets.
A pending host proposal also retires the native queue while the editor keeps
the proposal for settlement. Protected and read-only fields remain ineligible.

### Custom text surfaces and platform ownership

`TextSurfaceHostBridge` uses the [shared text contracts](./0016-retained-text-editing.md)
for input, clipboard access, focus, and custom text accessibility. The host
publishes a bounded window with a document-relative UTF-16 origin. Native
callbacks never borrow the live editor store.
The host checks target and seat identity and the generations relevant to each
operation. It reconciles queued edits with authoritative settlement and drops
dependent edits after rejection. Geometry queries use the current presentation.
Switching syntax providers does not transfer IME ownership.

The macOS adapter owns AppKit `NSTextInputClient` dispatch and its UTF-16 shadow.
The Linux adapter keeps winit as the Wayland and XIM transport, negotiates
surrounding text for eligible Wayland sessions (bounding UTF-8 excerpts to 3,999
bytes and treating zero-length `DeleteSurrounding(0, 0)` as a no-op), and clips
IME anchor rectangles to pane bounds. The WASM host uses W3C `EditContext` with
a DOM fallback. Together, these four adapters match or exceed GPUI's production
IME coverage without pulling language engines or COM TSF stores into the host.

### Cross-platform menu bar and context menu policy

Keep `CommandRegistry` → `ProjectedMenu` in `fret-core` and `NativeMenuProvider`
in `fret-host` as the single platform-neutral menu contract:

- **macOS (`platform/fret-platform-macos` + `fret-host`)**: Provide native
  AppKit `NSMenu` support for the global `NSApplication.mainMenu` bar (single
  app-level menu bar owner in `fret-host` so closing a background window never
  clears the active window's bar, installed/replayed post-launch on the main
  thread, preserving Services/Hide and routing Quit through host close veto)
  and opt-in native context popups. Native popup tracking must be deferred
  outside `winit::ApplicationHandler` borrows (with AppKit target/delegate
  callbacks strictly queueing opaque tokens) so run-loop wakes during tracking
  never re-enter a borrowed handler.
- **Windows & Linux**: Use Fret's themed client-area `@fret_ui/studio::MenuBar`
  with `WindowChromeSlots` and `MenuPopupBridge` by default so dark, light, and
  high-contrast themes, custom titlebar chrome, and cross-pane popups stay
  consistent across Windows 10/11 and Wayland/X11 desktops. Native Win32
  `TrackPopupMenuEx` or classic window `HMENU` adapters remain optional
  extensions under `platform/fret-platform-windows` for hosts that explicitly
  request legacy OS chrome (and, as in GPUI, must dispatch tracking outside
  host update borrows).

## Upstream References

- Glazier and druid-shell put selection, marked text, editing, and geometry
  behind an editor-provided `InputHandler`. GPUI also retains the focused
  editor's identity through handler replacement on repaint, targets IMM32 on
  Windows, implements `NSMenu` global menus only on macOS, and defers Win32
  `TrackPopupMenu` outside active UI updates. Fret keeps editor and menu
  identity in its host and exposes safe, non-reentrant platform adapters without
  depending on `fret-core` or winit inside `platform/*`.
  [Glazier](https://github.com/linebender/glazier/blob/main/src/text.rs),
  [druid-shell](https://github.com/linebender/druid/blob/master/druid-shell/src/text.rs),
  [Zed GPUI](https://github.com/zed-industries/gpui/blob/ae352876787d0f3ec39592b7ba8fc6186eb4700e/crates/gpui/src/platform.rs#L2261)
- WezTerm buffers Wayland preedit and commit events until the
  `zwp_text_input_v3.done` serial. That batching informs the event ordering used by
  `platform/fret-platform-linux` with the winit transport.
  [WezTerm](https://github.com/wezterm/wezterm/blob/main/window/src/os/wayland/inputhandler.rs)

## Consequences and Trade-offs

- Each platform adapter owns native handle/object lifetime, weak-reference
  retention (such as AppKit `NSMenu`/`NSMenuItem` delegates and targets), and
  teardown. The boundary checker keeps `platform/*` free of internal Fret
  dependencies and out of the driver, hostless runtime, minimal runtime, and
  language server graphs.
- Windows text services receive composition and candidate positioning via IMM32;
  native TSF surrounding-text queries and reconversion remain explicitly out of
  scope unless future Win11 requirements justify a dedicated TSF architecture.
- Windows and Linux apps ship consistent themed client-area menu bars out of
  the box, while macOS apps integrate natively with the system top menu bar.

## Considered Options

- **Keep winit as the Windows IME owner.** Rejected: depends on upstream fixes
  to reentrant IMM32 calls while holding the winit window mutex.
- **Maintain a Windows TSF (`ITextStoreACP`) text store.** Deferred as an
  explicit non-goal for the GPUI-parity baseline: requires a second UTF-16
  document mirror, COM lock scheduling, and reconciliation after every edit.
- **Mandate native OS top menu bars on Windows (`HMENU`) and Linux (GTK/DBus).**
  Rejected: classic Win32 `HMENU` top bars lack official dark-theme support and
  Linux desktop menu protocols are fragmented; client-drawn themed menu bars
  plus native macOS `NSMenu` match GPUI, VS Code, Figma, and Blender.
