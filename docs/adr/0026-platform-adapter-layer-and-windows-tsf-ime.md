# ADR-0026: Isolate Windows TSF and IMM32 in the Platform Adapter

- **Status**: Accepted
- **Date**: 2026-12-23

## Context and Decision Drivers

- Weasel can send IME messages synchronously during an IMM32 call. The
  winit-win32 beta.5 IME update path holds its window mutex across those calls,
  so a reentrant window procedure can deadlock the UI thread.
- Text Services Framework (TSF) needs a UTF-16 document, focus associations,
  and physical screen geometry. The retained editor already owns the draft,
  composition, and shaped caret geometry.
- The native window host needs a safe Rust interface with the same retained
  input contract as embedded and headless hosts.

## Decision Outcome

Place OS bindings in per-OS crates under `platform/`. The first adapter,
`fret-platform-windows`, is a dependency of `fret-host` on Windows. The adapter
owns Win32 and COM calls and audits each unsafe operation. The host retains its
unsafe-code prohibition. The `ffi/` layer owns outward C ABI exports.

Use one activated TSF manager per UI thread and one document manager per HWND.
Attach a context for each eligible editor session. Its `ITextStoreACP` reads the
adapter's UTF-16 shadow and maps client-pixel caret geometry into screen pixels.
Composition and edit events return to the host as queued input. The host
validates window, editor identity, session, and document revision before applying
an edit. Password and secret fields keep TSF focus disassociated.

Record each document lock before calling the TSF advice sink and release all
Rust borrows before the callback. Drain deferred locks between host input and
layout operations. A thread-local message hook gives TSF the first opportunity
to handle keys before Windows translates them. The host accepts one active IME
source per HWND.

Use direct IMM32 calls when TSF activation or context attachment fails. The
fallback captures the native composition messages at the HWND and forwards them
through the same editor session. It completes the focused composition before
disassociating its input context. Both paths let Windows dispatch synchronous
messages with the winit window mutex released.

### Custom text surfaces and platform ownership

`TextSurfaceHostBridge` uses the [shared text contracts](./0016-retained-text-editing.md)
for input, clipboard access, focus, and custom text accessibility. The host
publishes a bounded window with a document-relative UTF-16 origin. Native
callbacks read the adapter's shadow and never borrow the live editor store.
The host checks target and seat identity and the generations relevant to each
operation. It reconciles queued edits with authoritative settlement and drops
dependent edits after rejection. Geometry queries use the current presentation.
Switching syntax providers does not transfer IME ownership.

The macOS adapter owns AppKit `NSTextInputClient` dispatch and its UTF-16 shadow.
The Linux adapter keeps winit as the Wayland and XIM transport. It negotiates
surrounding text for eligible Wayland sessions and bounds the UTF-8 excerpt to
3,999 bytes. The WASM demo handles browser composition in its DOM bridge.
These paths share editor semantics without pulling language engines into the host.

## Upstream References

- Glazier and druid-shell put selection, marked text, editing, and geometry
  behind an editor-provided `InputHandler`. GPUI also retains the focused
  editor's identity through handler replacement on repaint. Fret keeps that
  identity in its host and exposes `WindowsIme` for an HWND on its owning
  thread. An external engine such as nara can supply its own editor and event
  loop, publish the draft, UTF-16 selection, and physical client rectangle,
  and drain typed events without a dependency on `fret-core` or winit. Within
  this workspace, `fret-host` is the sole consumer.
  [Glazier](https://github.com/linebender/glazier/blob/main/src/text.rs),
  [druid-shell](https://github.com/linebender/druid/blob/master/druid-shell/src/text.rs),
  [Zed GPUI](https://github.com/zed-industries/gpui/blob/ae352876787d0f3ec39592b7ba8fc6186eb4700e/crates/gpui/src/platform.rs#L2261)
- tcw3's Windows text store is the reference for canonical `IUnknown` sink
  identity, releasing the edit borrow before `OnLockGranted`, surrogate-aware
  offsets, and physical screen extents. Fret grants deferred locks at the
  next safe host boundary, supports partial reads in raw UTF-16 units,
  rejects edits that split a surrogate pair, and returns `TS_E_NOLAYOUT`
  while the host prepares geometry.
  [tcw3](https://github.com/yvt/Stella2/blob/master/tcw3/pal/src/windows/textinput/textstore.rs)
- WezTerm buffers Wayland preedit and commit events until the
  `zwp_text_input_v3.done` serial. That batching informs the event ordering used by
  `platform/fret-platform-linux` with the winit transport.
  [WezTerm](https://github.com/wezterm/wezterm/blob/main/window/src/os/wayland/inputhandler.rs)

## Consequences and Trade-offs

- TSF gets the published surrounding window, selection, and current caret geometry
  while the retained editor continues to settle all edits.
- The Windows adapter owns focus teardown, COM and message-hook lifetime, and
  deferred callbacks. The boundary checker keeps its dependency out of the
  driver, hostless runtime, minimal runtime, and language server graphs.
- Direct IMM32 preserves composition and candidate placement when TSF is
  unavailable. Surrounding-text queries require TSF.

## Considered Options

- **Keep winit as the Windows IME owner.** This depends on upstream changes to
  the reentrant IMM32 calls and the addition of native TSF document support.
- **Use direct IMM32 for every Windows window.** This addresses the deadlock and
  provides candidate positioning. TSF adds document and selection queries for
  native text services.
