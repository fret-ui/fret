# Team contracts for Fret packages

Component, host, editor, and game teams use these contracts when they publish or
consume a Fret package independently. Keep the previous release's contract snapshot
and a small set of consumer fixtures that run unchanged against the candidate.
[Language specification](fret-language-spec.md) | [Package and binary ABI](fret-pkg-abi-spec.md)

## Public component interfaces

Give each public `[exports]` path an owner. Route cross-package imports through
stable facades and keep the public paths and aliases when moving implementations.
Compile an unchanged downstream package when changing parameters, events, slots,
or exposed parts.

Use `fill editor { ... }` when the fill reads no payload fields. Use
`fill editor(label: title) { ... }` when it only reads `label`. Positional fills
and relays depend on the full ordered signature. Assert the rendered text or
emitted value when testing a reorder of fields with the same type.

Review `fret check --schema-json` before publishing a Library. Each
`slot_signatures` entry records the ordered fields, `required`, `has_fallback`,
flow-root `cardinality`, `anchored`, `repeatable`, and the effective `parts` and
`capability_mask`. Removing an anchored slot's fallback can require consumers to
provide a fill. A relay can inherit constraints from the destination slot.
[Component craft standards](component-craft-standards.md)

## Library source API acceptance

Save the released library's public source snapshot with
`fret api-check <lib> --write-baseline <path>`. Use
`fret api-check <new> --baseline <path>` in CI, or compare two source trees with
`fret api-check <old> <new>`. The command accepts package directories,
`fret.toml`, and public facade files. Use `--emit-snapshot` to print the JSON
snapshot or `--format human|compact|json` to select a diagnostic format.

The check follows manifest export paths, re-export aliases, and nested public
namespaces. It covers component bindings, outputs, events, flow roots, slot
fields, fill constraints, part capabilities, function and context signatures,
constant types, and exported types, tokens, themes, and skins. It also checks
the struct and enum definitions reachable through public signatures.
Consumers can import a dependency's types directly. Keep the dependency package,
export path, and public type names stable even when the library only mentions the
local alias in a parameter. Regenerate older baselines that lack these bindings.
Removing a public name, default, or fallback and tightening a binding or fill
contract fail by default. Adding a defaulted parameter, widening a read-only
parameter to nullable, or adding a slot field for named fills is compatible.
Changing a default or reordering same-type slot fields produces a warning
because existing consumers can compile with different behavior.
Keep an unchanged external consumer in release verification, especially when
its fills use legacy positional binders or relay a complete payload.

Use `fret api-check` for `role = "library"` and `fret semver-check` for the
host and Mod compatibility contracts of a `role = "app"` package. The
`api_compat` lint group configures source compatibility diagnostics.
[Component craft standards](component-craft-standards.md#5-dogfooding-driven-dsl-lint--preview-oracle-candidate-ledger)

## Host entry and attachment acceptance

Save the released App snapshot with `fret semver-check <app> --write-baseline <path>`.
Compare the candidate with `fret semver-check <new> --baseline <path>`. Removing
a public mount name from the App entry or an `[exports]` subpath fails by
default, including zero-port entries and re-export aliases. Keep the old name
during a migration. Hosts can still supply optional arguments. Removing or renaming
one triggers `app_breaking_entry_param_removed`. Narrowing its type, rejecting null,
or removing an enum variant triggers `app_breaking_entry_param_type_changed`.
The VM admits `UiValue::Length` for both `Length` and `Size`. A `Number` accepts
finite `F64` values, including `Ratio` values, and rejects `I64`. Check each
qualified export independently. Review editor `secret: true` and host
`PathPrivacy::Secret` separately. Removing either changes confidentiality even
when the `String` signature is unchanged.
Preserve field order for positional records and append new enum variants to keep
existing discriminants stable. `app_entry_snapshot_incomplete` flags missing entry
or parameter metadata. Rebuild that baseline from the released source revision.

Keep a table of the actual host calls and plugin attachments. Each row should
specify an entry, arguments, and any UI state required to find its attachment.

| Host dependency | Example | Acceptance check |
| --- | --- | --- |
| Named mount | `Inspector` with `title: String` | Mount the candidate with the old name and values. Assert the displayed title. |
| Required nullable argument | `subtitle: String?` with no default | Supply `UiValue::Null` to clear it. Assert that omitting the argument is rejected. |
| Fixed plugin slot | `scene-tools` in `Inspector` | Give the slot a unique key. Mount the Rust child and exercise the attachment after reload. |
| Repeated slot key | `fields` in two panel instances | Find each actual panel and assert `host_slot_in(panel, "fields")`. The snapshot checks reachability by entry and key. |
| Slot in a data row | `row-tools` for a selected record | Resolve the row by its business key and exercise the slot after sorting and recycling. |
| Rejected reload | Candidate with an invalid entry argument | Confirm that the original mount, focus, and uncommitted draft remain usable. |

`FretBundle::mount` and bundle reload check required arguments, supplied names,
duplicates, and value types where the binary reflects them. Explicit null needs
a reflected nullable type. A partial preview can set
`BundleMountOptions::allow_incomplete_parameters` to permit missing arguments.
Use the strict default for host acceptance. Record the source revision and host
binding version with the snapshot. Hosts that pin the full schema can set
`host_schema_hash_changed = "deny"` and update the baseline after testing the
new bindings. [Engine integration](engine-integration.md)

## Editor sessions and game actions

Bind an edit session to the document, target object or selection set, field, and
selection generation. When the selection changes, cancel the old draft, save it
with its owner, or commit it to its original target before retargeting. An
`.enter` text edit can hold a draft before the host receives an action. Use
stable handles on the same object across refresh and reload. Check the captured
target and generation when applying an async result or late edit receipt. Test
same-name objects and A → B → A. Resolve undo and drag completion against the
targets captured at the start of each operation. For incremental reflected edits,
pass the applied receipts to `fret_inspector::GestureEditCoalescer` with the
selection epoch and gesture token. Flush the coalescer when the gesture ends so
undo and redo can check the complete transition against the live values.
[Editor example](../crates/fret-host/examples/editor/inspector.rs)

Drive reorderable menus from data and emit a typed `RowKey` with a shared action
such as `menu.pick`. The host resolves the key to a game command. Keep fixed
commands such as Back explicit. Reorder and remove rows after focusing an item,
then verify the emitted key, seat, surface, and focus owner.
[Game HUD example](../registries/stories/src/game/hud_kit_suite.fret)

## Material handoff

Use `fret check --schema-json` to hand off each shader's registration name,
reference sites, `param_schema_hash`, `byte_size`, and per-field `wire_type`.
`byte_size` gives the size of Fret's canonical host ABI wire struct. The
renderer packs GPU uniform bytes separately using its uniform descriptor.
A number tuple, an integer tuple, and an `x`/`y` record can share the `Vec2`
summary while using different signatures. Reordering fields in a record literal
or changing only values preserves its layout. Review `app_material_abi_changed`
diagnostics by shader name and exercise the affected host registration with the candidate.
[Custom GPU passes](engine-integration.md#custom-gpu-passes)
