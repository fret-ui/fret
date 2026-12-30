# fret-loader

Zero-`unsafe`, zero-panic, zero-ambient-I/O verifier for Fret `.fretb` and `.fretpak` binary ABI v1 containers (`docs/fret-pkg-abi-spec.md`).

`fret-loader` has zero external dependencies and targets both 64-bit native hosts and 32-bit `wasm32-unknown-unknown`. Cryptographic primitives (`BLAKE3_128`, `Ed25519`) and host lookup tables are injected as closures so the verifier stays hostless and deterministic.

## Verified Layers

- **Container envelopes (`container`)**: 48 B `.fretpak` directory & payload digest checks, 80 B `.fretb` header with an ABI fingerprint + 16 B zero-gap/zero-padding directory entries (`0x01..=0x11`), role section ACLs, and optional/required 96 B domain-separated Ed25519 signature verification.
- **Admission & Mod bounds (`admission`)**: 48 B `0x01 StaticAdmission`, binary SemVer range checks, cumulative `MountProfile` quotas, 12-pool `PoolRelocationBase`, and Mod motion timing anti-strobe / anti-spin / anti-zombie-exit verification.
- **Ink, gradients, backgrounds, and typography (`ink_and_text`)**: Four-state `InkSlotId`, static RGBA finite/HDR checks, 64 B `TextStyle` 4-slot decoding & anti-micro-font clamping, 80 B `GradientTemplateDesc`, and 32 B `BgImageTemplateDesc`.
- **Type table and sparse imports (`type_table`)** — `verify_type_table` checks built-in and nominal type IDs, child ranges and acyclicity in a non-recursive `O(N+E)` pass. Only boxed `List` elements may refer forward. Nominal kind 4 is invalid and header byte 1 must be zero. The loader relocates type IDs and validates 24 B `ImportedTokenSlotDesc` records.
- **Structured expression DAGs (`expr_dag`)** — The `0x0D FlatExprDag` directory covers every operation exactly once and requires descriptor byte 8 to be zero. `verify_single_flat_expr_dag` checks owner-specific opcode allowlists, live registers, exact types, nullability, atomic enum construction, and zeroed unused operands.
- **Host bus bindings (`host_bus`)**: App-only `0x0A HostBusBindings` 32 B header and 5 descriptor tables (`ExternSlotDesc`, `ActionDesc`, `ControlWrapDesc`, `MaterialParamLayout`, `EntryPortDesc`).
