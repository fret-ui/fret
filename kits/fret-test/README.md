# fret-test

Deterministic headless testing, surface audits, layout anomaly checks, and sRGB golden capture for retained Fret UIs.

## Capabilities

- **Deterministic Harness (`FretTester`)**: Drives `UiTree`, `DataStore`, `BaseRuntime`, and `UiSurfaceRuntime` with injected clocks, viewport metrics, pointer/keyboard/AccessKit inputs, and frame-budget assertions.
- **Surface Audit & Contract Matrix (`surface-audit` feature)**: Runs AccessKit semantics audits, layout-invariant checks, and multi-skin component contract matrices (`matrix`).
- **sRGB Goldens (`cpu-golden` & `golden` features)**: Captures and diffs deterministic CPU (`fret-cpu`) and opt-in GPU (`fret-wgpu`) PNG fixtures. Set `FRET_UPDATE_GOLDENS=1` to intentionally recapture fixtures.
- **Allocation & Stateful Probes (`allocations`, `stateful` features)**: Measures steady-state heap allocations and replays `arbitrary`-driven stateful interaction sequences.

## License

Dual-licensed under Apache-2.0 or MIT.
