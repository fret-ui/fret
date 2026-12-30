# ADR-0006: Settle Typed Bindings with Explicit Ownership

- **Status**: Accepted (amended by [ADR-0029](./0029-pre-v1-dsl-ergonomics-and-controller-wire-separation.md), privacy superseded by [ADR-0033](./0033-sensitive-control-redaction-and-physical-mod-isolation.md))
- **Date**: 2026-12-04

## Context & Decision Drivers

- Shared host values, mount-local state and component-owned drafts have different writers and lifetimes.
- Binding updates should follow declared dependencies so idle views remain idle.
- Optional controlled inputs need precise, statically checked presence and write rules.

## Decision Outcome

The frozen v1 component contract distinguishes `inout value: T` (a required
writable connection), `inout value: T = state(default)` (a controlled connection with
component-owned fallback storage), and `inout? value: T` (an unbacked optional
relay). `<=>` binds a writable place. `<=>?` forwards optional channel
availability, and `is_provided(value)` establishes presence before an unbacked
read. A write intent follows its declared channel to the owning host or
component. [Host settlement ADR](0011-host-settled-edits.md)

Expressions and structural readers subscribe to their declared dependencies.
Settling changed values in dependency order stops propagation when a value is
unchanged. Host state and permissions belong to the host binding contract.
Component state and uncontrolled fallback slots live with their owning
instance. In the current runtime API, shared paths live in the host-owned
`DataStore`. A store flush settles changed computed paths and their readers.
A mount flush targets one mounted UI. Declarative event operations stage
local state changes before host actions are dispatched. See the frozen
[language specification](../fret-language-spec.md) for binding, flow and
lifecycle rules and [Core Contracts](../contracts.md) for current runtime
ownership.

[ADR-0033](./0033-sensitive-control-redaction-and-physical-mod-isolation.md)
supersedes the original `Secret<T>` information-flow rules. Sensitive editors
use `String` with `secret: true`. The host marks protected `DataStore` paths
`PathPrivacy::Secret` and enforces access when bindings resolve and change.

## Consequences & Trade-offs

| Gains | Costs |
| --- | --- |
| Writers and lifetimes are explicit and dependency work is targeted. | Optional relays require explicit presence checks, and hosts must settle writes addressed to host-owned state. |

## Considered Options

| Option | Outcome | Reason |
| --- | --- | --- |
| Typed channels and dependency-directed settlement | Chosen | Ownership and writability are represented in the type and binding contracts. |
| Unrestricted write-through bindings | Rejected | Multiple views could silently compete to mutate shared application state. |
| Poll all expressions each frame | Rejected | Unchanged and idle bindings would incur work without a dependency change. |
