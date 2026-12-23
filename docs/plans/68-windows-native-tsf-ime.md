# Plan 68: Windows Native TSF (`ITfTextStoreACP`) + Lock-Free IMM32 Fallback (`platform/fret-platform-windows` → `fret-host`)

**Status:** Planned  
**Priority:** P1 (Fixes live Windows Weasel / 小狼毫 Rime `TextArea` freeze & upgrades Windows IME beyond IMM32/CUAS)  
**Authoritative References:** [ADR-0016](../adr/0016-retained-text-editing.md), [ADR-0001](../adr/0001-hostless-runtime.md), [Core Contracts](../contracts.md), [Architecture](../architecture.md)

---

## 1. Root Cause & Architectural Diagnosis

Live testing on Windows with **Weasel (小狼毫 Rime)** inside Gallery's multiline `TextArea` ("Review notes") exposed an upstream same-thread deadlock in `winit-win32 0.31.0-beta.5`:

1. **`winit-win32` Mutex-Held Re-entrancy Deadlock**: In `winit-win32/src/window.rs::request_ime_update`, `winit` acquires a non-reentrant `std::sync::Mutex` (`self.window_state.lock().unwrap()`) and **keeps the lock held** while invoking `ImmAssociateContextEx`, `ImmSetCompositionWindow`, and `ImmSetCandidateWindow`.
2. **TSF/CUAS Synchronous Callback**: Modern Windows TSF IMEs (Weasel/Rime, modern MS Pinyin) bridged onto IMM32 windows via Windows CUAS (`msctf.dll`) synchronously dispatch `WM_IME_SETCONTEXT` / `WM_IME_COMPOSITION` / `WM_IME_ENDCOMPOSITION` via `SendMessageW` back into `winit`'s `WNDPROC` on the same UI thread. `WNDPROC` calls `userdata.window_state_lock()` on the already-held `std::sync::Mutex` → **instant same-thread deadlock**.
3. **IMM32 Limitations**: Even without `winit`'s lock bug (compare GPUI, which also uses IMM32 without locking across `Imm*`), IMM32 lacks native TSF surrounding-text queries, touch-keyboard auto-invocation, reconversion, and clean Win+`.` / voice-typing integration, and `winit-win32` omits GPUI's `ImmNotifyIME(NI_COMPOSITIONSTR, CPS_COMPLETE)` pre-disable flush.

---

## 2. Boundary & Safety Architecture

- **Per-OS Audited Platform Adapter Layer (`platform/fret-platform-<os>`)**: Mirroring GPUI (`gpui_platform_windows`/`mac`/`linux`), `winit`, and AccessKit, OS-specific FFI/COM/ObjC bridges live in a dedicated top-level `platform/` layer organized by operating system (keeping `ffi/` strictly for outward C ABI exports such as `ffi/fret-ffi`). This plan introduces `platform/fret-platform-windows` (starting with `ime::{tsf, imm32}`, ready to house future Win32 window/backdrop/DirectManipulation adapters without feature-crate fragmentation), with symmetric `platform/fret-platform-macos` and `platform/fret-platform-linux` added only when needed.
- **Zero `unsafe` in `crates/` and `kits/`**: `crates/fret-host` (and every crate in `crates/` and `kits/`) retains `#![forbid(unsafe_code)]` and zero direct proc-macro dependencies. `platform/fret-platform-windows` enforces `#![deny(unsafe_op_in_unsafe_fn)]` + mandatory `// SAFETY:` comments, encapsulates all Win32 COM (`ITfTextStoreACP` / `ITfThreadMgr` / `ITfDocumentMgr` / `ITfContextOwnerCompositionSink`) and lock-free IMM32 (`ImmGetContext` / `ImmSetCompositionWindow` / `ImmSetCandidateWindow` / `ImmNotifyIME` / `ImmAssociateContextEx`) calls behind a **100% safe, re-entrancy-safe Rust API** consumed exclusively by `crates/fret-host` under `[target.'cfg(target_os = "windows")'.dependencies]`.
- **Zero Impact on Hostless / macOS / Linux / Wasm**: `platform/fret-platform-windows` is mechanically gated by `tools/check_boundaries.py` so no hostless crate, `fret-driver`, macOS, Linux, or `wasm32-unknown-unknown` build can ever pull it in.

---

## 3. Two-Layer Implementation Waves

### Wave 1 (`P68-W1`): `platform/fret-platform-windows` Lock-Free IMM32 + Native TSF `ITfTextStoreACP` Core

- **Lock-Free IMM32 Module (`platform/fret-platform-windows/src/ime/imm32.rs`)**:
  - Direct lock-free `set_ime_cursor_area(hwnd, physical_rect)` calling `ImmSetCompositionWindow(CFS_POINT)` and `ImmSetCandidateWindow(CFS_CANDIDATEPOS)` (matching GPUI, never holding any window-state mutex).
  - Direct lock-free `complete_and_disable_ime(hwnd)` checking `GetFocus() == hwnd` before invoking `ImmNotifyIME(himc, NI_COMPOSITIONSTR, CPS_COMPLETE, 0)` and disassociating context cleanly (preventing stranded Weasel/Rime compositions across focus changes).
  - Direct lock-free `enable_ime(hwnd)` without calling `winit-win32`'s mutex-holding `request_ime_update`.
- **Native Windows TSF Engine (`platform/fret-platform-windows/src/ime/tsf.rs`)**:
  - Thread-local COM initialization (`CoInitializeEx(COINIT_APARTMENTTHREADED)` with `RPC_E_CHANGED_MODE` tolerance) + `ITfThreadMgr` activation (`Activate` / `Deactivate`) + per-HWND `ITfDocumentMgr` / `ITfContext` creation & `AssociateFocus`.
  - Pure-Rust snapshot & mutation bridge backing `ITfTextStoreACP` + `ITfContextOwnerCompositionSink`:
    - **Two-phase re-entrancy-safe locking (`RequestLock`)**: Supports `TS_LF_READ` / `TS_LF_READWRITE` / `TS_LF_SYNC` and returns `TS_S_ASYNC` when Fret is mid-flush/layout, draining queued lock requests at the next safe host boundary (never holding a lock across `OnLockGranted` or `SendMessageW`).
    - **UTF-16 Document & Surrounding Text**: `GetStatus`, `GetEndACP`, `GetText`, `GetSelection`, `SetSelection`, `InsertTextAtSelection`, `SetText`, `QueryInsert`, `RetrieveRequestedAttrs`, `GetActiveView`.
    - **Pixel-Accurate Screen Geometry**: `GetScreenExt` (client rect in screen pixels via `ClientToScreen`) and `GetTextExt` (physical screen-space caret/composition `RECT` for multiline wrapped `TextArea`, scrolled viewports, and fractional HiDPI; returns `TS_E_NOLAYOUT` cleanly when clipped/pending).
    - **Composition Lifecycle**: `OnStartComposition`, `OnUpdateComposition`, `OnEndComposition` translated into strongly typed `Win32ImeEvent::{Preedit, Commit, ReplaceRange, Cancel, RequestLayout}` queued into `fret-host`'s existing `ImeTarget` / `ImeSessionStamp` / `ImeEscape` pipeline.
    - **Secret/Password Suppression**: Disassociates active text context (`AssociateFocus(hwnd, None)`) whenever `ImePurpose::Password` or `SemanticsFlags::SECRET` is active.
    - **Graceful Fallback**: If TSF activation fails in restricted/headless/Wine environments, automatically falls back to the lock-free IMM32 backend without crashing or hanging.
- **Unit & Re-entrancy Conformance Tests**:
  - Lock-state machine tests (`TS_E_NOLOCK`, nested `RequestLock` → `TS_S_ASYNC` deferral, UTF-16 surrogate pair boundary safety, composition start/update/commit/cancel, `GetTextExt` coordinate mapping, password focus disassociation, lock-free IMM32 fallback).

### Wave 2 (`P68-W2`): `fret-host` Integration, ADR & Windows Verification

- **Wire `platform/fret-platform-windows` into `crates/fret-host/src/shell/window/{ime.rs, window_seam.rs}`**:
  - Under `#[cfg(target_os = "windows")]`, bypass `winit-win32`'s mutex-holding `request_ime_update` completely and drive native TSF (with automatic lock-free IMM32 fallback).
  - Enable `supports_surrounding_text() == true` on Windows when TSF is active so `SurroundingSnapshot` feeds live surrounding text into `ITfTextStoreACP` (`OnTextChange` / `OnSelectionChange` / `OnLayoutChange`).
  - Route `Win32ImeEvent` cleanly through `NativeWindow::ime_event` preserving `ImeSessionStamp`, `ImeEscape` handoff, and zero-alloc `TextEditState` preedit invariants.
  - Ensure `WM_IME_*` fallback events from `winit` are ignored (no double-insert!) while TSF owns the HWND's `ITfDocumentMgr`.
- **Governance & Boundaries**:
  - Author ADR-0026 (`docs/adr/0026-platform-adapter-layer-and-windows-tsf-ime.md`), update `docs/architecture.md` with the `platform/` layer, and register `PLATFORM_FFI_CRATES = {"fret-platform-windows"}` in `tools/check_boundaries.py` (enforcing `unsafe_op_in_unsafe_fn = "deny"`, `fret-host`-only Windows target dependency, zero hostless leakage).
  - Verify `cargo nextest` across root (`fret-host`, `fret-core`, `fret-platform-windows`), `wasm32-unknown-unknown`, `check_boundaries.py`, `check_docs.py`, and live Windows `TextArea` TSF/IMM32 smoke tests.
