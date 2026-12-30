# ADR-0033: Sensitive Control Redaction and Physical Mod Isolation

- **Status**: Accepted. Supersedes the `Secret<T>` information-flow decision in [ADR-0006](./0006-reactive-state.md). Binding ownership and settlement remain in force.
- **Date**: 2026-12-30

## Context & Decision Drivers

A credential editor controls what a user, assistive technology or an inspector can
observe. The host controls which physical paths a mount may access. A host can
change a path's privacy while the UI is running. Source types alone cannot
make that decision for an existing binding or an imported table.

## Decision Outcome

Enforce privacy at the sensitive editor and at the physical host store.

- `PasswordInput` and `SecretPinInput` expose `inout value: String`. The actual
  `text_input` or `text_area` sets `secret: true`. This emits `ROM_NODE_SECRET`
  (`1 << 2`) and projects `SemanticsFlags::SECRET`. The editor blocks copy and
  cut, redacts AccessKit, DevTools and Inspector output, isolates glyphs with
  `PrivateGlyph` and scrubs `StagedEditorText::Secret` with `zeroize`. Hosts
  authorize submission through `commit_secret_editor`, `SubmitGrant` and
  `SubmitReceipt`.
- `DataStore` checks `PathPrivacy::Secret` on the physical path. A `Sandboxed` Mod
  cannot mount a binding to it, read it, write it or import it as a `KeyedTable`,
  even with an explicit allowlist entry. On `Trusted` mounts only `node.secret`
  editors can read it. Promotion immediately revokes other reads and animation
  `restart` triggers.

## Consequences & Trade-offs

The language, compiler, binary verifier, VM and generated bindings share ordinary
value types. The [wire format](../fret-pkg-abi-spec.md) retains record offsets
and requires zero in reserved fields. Authors must keep plaintext out of ordinary
labels, actions and logs. Redaction follows the editor. It cannot protect a copy
made elsewhere or hide pixels during an explicit reveal.

## Considered Options

- **Editor redaction and physical checks (chosen).** Both decisions are enforced
  where the current state is available and can be tested independently.
- **Retain static IFC taint tracking.** It could diagnose some accidental flows,
  but required parallel rules for generics, projections, bytecode and bindings
  while still requiring live checks for permission changes.
- **Mask displayed characters alone.** This leaves clipboard, accessibility,
  inspection and host path access unprotected.
