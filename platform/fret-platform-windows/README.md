# fret-platform-windows

Native Windows platform services for the Fret host (`fret-host`), isolating Win32 Text Services Framework (TSF) IME integration behind a dedicated platform crate while keeping the text store state model portable across platforms.

## Responsibilities

- **Portable TSF text store (`store`)**: Pure-Rust text store buffer, selection, composition range, and lock queue model usable in cross-platform tests.
- **Win32 IME bridge (`WindowsIme`, `Win32ImeEvent`, `PhysicalRect`)**: Windows-only COM/TSF integration (`#[cfg(target_os = "windows")]`) translating native IME composition, candidate bounds, and deferred lock callbacks for `fret-host`.
