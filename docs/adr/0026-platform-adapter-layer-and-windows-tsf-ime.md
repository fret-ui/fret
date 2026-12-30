# ADR-0026: Isolate Windows IMM32 in the Platform Adapter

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
owns Win32 calls and audits each unsafe operation. The host retains its
unsafe-code prohibition. The `ffi/` layer owns outward C ABI exports.

Use one IMM32 connection per HWND on its owning UI thread. A window subclass
queues stamped preedits, results, and cancellation notifications. Native calls
run without holding the winit window mutex or borrowing the event queue. The
adapter positions composition and candidate windows in physical client pixels.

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
  loop, publish a session stamp and physical client rectangle, and drain
  typed events without a dependency on `fret-core` or winit. Within
  this workspace, `fret-host` is the sole consumer.
  [Glazier](https://github.com/linebender/glazier/blob/main/src/text.rs),
  [druid-shell](https://github.com/linebender/druid/blob/master/druid-shell/src/text.rs),
  [Zed GPUI](https://github.com/zed-industries/gpui/blob/ae352876787d0f3ec39592b7ba8fc6186eb4700e/crates/gpui/src/platform.rs#L2261)
- WezTerm buffers Wayland preedit and commit events until the
  `zwp_text_input_v3.done` serial. That batching informs the event ordering used by
  `platform/fret-platform-linux` with the winit transport.
  [WezTerm](https://github.com/wezterm/wezterm/blob/main/window/src/os/wayland/inputhandler.rs)

## Consequences and Trade-offs

- The Windows adapter owns input context association, subclass lifetime and
  teardown. The boundary checker keeps its dependency out of the driver,
  hostless runtime, minimal runtime, and language server graphs.
- Windows text services receive composition and candidate positioning only.
  Native surrounding-text queries and arbitrary document edits are unavailable.

## Considered Options

- **Keep winit as the Windows IME owner.** This depends on upstream changes to
  the reentrant IMM32 calls.
- **Maintain a TSF text store.** Document and selection queries require a second
  UTF-16 representation, lock scheduling, and reconciliation with the editor
  after each native edit.
