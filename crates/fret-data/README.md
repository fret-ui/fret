# fret-data

`fret-data` connects Fret's retained trees to reactive data and provides the `UiReflect` schema
bridge. By default, verify a precompiled `.fretb` with `runtime::FretBundle::from_fretb` and mount
an entry with `FretBundle::mount`. Use `patch::CompiledModule::from_verified_bundle` when
supplying a verified row template to `VirtualRowPool`.

Enable the `source` feature to compile `@fret(1)` documents in the host. The `hot-reload` feature
includes source support and adds the live source reload APIs.

1. Parse standalone source with `parse_blueprint`, or use `asset::load_blueprint` with an application-provided `AssetProvider` to load imports.
2. Compile a `UiBlueprint` once and mount the resulting `CompiledModule` into one or more trees. Each mount retains its own runtime state.
3. Update the application model through `DataStore` paths and flush the mounts to apply dependent bindings. Use `BlueprintDraft` and `SandboxPolicy` for validated changes to a live mount.

Use `render_slot { id: 7 }` to insert a caller-owned draw in paint order. The required `id` is a
`u32` slot number. Give the node a stable string `key` to retain its identity when the slot
number changes. A template can bind the number with `render_slot { id: slot_number }`.

`viewport { fit: "contain" }` preserves the source aspect ratio by default. Use `fill` to stretch or
`cover` to fill and crop. The `clip-path` property takes `none` or a strictly convex
`polygon(x y, ...)` with three to eight points in `px` or `%`. The `skew-x`, `skew-y`,
`rotate-x`, and `rotate-y` properties take radians or quoted `deg`/`rad` values.
`translate-z` and `perspective` use logical pixels.

The optional `atlas` feature parses and validates sprite atlas metadata independently of GPU texture creation. See the [.fret language reference](https://github.com/fret-ui/fret/blob/main/docs/fret-language-spec.md) for templates, bindings, and styling.

Licensed under either MIT or Apache-2.0, at your option.
