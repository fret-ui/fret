# fret-bindgen

Generate host bindings from the five verified ABI v1 tables of a compiled `@fret(1)` App. Use `fret-bindgen` from `build.rs` or in a test that checks generated source into version control.

```rust
use fret_bindgen::{Options, generate};
use fret_data::parse_blueprint;

let blueprint = parse_blueprint(r#"@fret(1)
extern readonly hp: Number = "player.hp"
action cast(u64) = "hud.cast"
export component Hud() { row { on press => emit cast(1u64); text(f"HP {hp}") } }
"#)?;
let generated = generate(&blueprint, &Options::default())?;
assert!(generated.code().contains("pub const PLAYER_HP"));
assert!(generated.code().contains("pub const HOST_SCHEMA_HASH"));
# Ok::<(), Box<dyn std::error::Error>>(())
```

Use `generate_with_provider` for source closures loaded through an `AssetProvider`. `Generated::dependencies` contains their deduplicated source URIs and `Generated::manifest.dependencies` preserves provider revisions. A package with a `fret.toml` can be loaded with `UiBlueprint::from_package_files`. Set `Options::entry` to select one exported component name in `Entries`. Externs, actions and port descriptors describe the App-wide bus in every output.

## Compile a package in a companion crate

Give a thin bindings crate a build dependency on `fret-bindgen`. Keep the game or editor in a separate crate so Cargo can reuse its build script fingerprint across application edits. Call `compile_package("ui/fret.toml", &options)` in tests or tools. In `build.rs` the companion function also prints one `cargo:rerun-if-changed` line per compiler-read manifest, lockfile or linked source. It watches whole files, so splitting presentation from contract declarations helps keep generated source stable. Unlinked files, textures and the package directory are never watched.

```rust,no_run
use fret_bindgen::{compile_package_for_build, Options};
use std::{env, path::PathBuf};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bindings = compile_package_for_build("ui/fret.toml", &Options::default())?;
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    bindings.write_if_changed(out.join("ui.rs"))?;
    Ok(())
}
```

Include the result with `include!(concat!(env!("OUT_DIR"), "/ui.rs"))`. Package paths stay inside the manifest directory. For externally supplied dependencies use the existing in-memory package or provider APIs.

A `bus Table` creates `table::ViewModel`, `table::Action` and `table::Write`. The root model synchronizes its `table` field along with ungrouped setters. The action and write variants wrap their corresponding bus enums. An explicit wire key keeps the authored bus and member names. Use `Options::path_types` to substitute a domain codec for a nominal slot. The generated constant assertion checks `UiCodecLayout::TYPE_LAYOUT_HASH` against the extern descriptor. Match `#[ui_codec(package = "...")]` to the manifest name.

## Bind and mount

Pass a verified `fret_data::runtime::FretBundle` to `Bindings::bind(&bundle, &mut store)`. It checks the full 128-bit `HOST_SCHEMA_HASH` before interning paths and actions. Use `Bindings::verify_schema` when another part of the host owns the store. Supply `bindings.paths.extern_paths()`, `HOST_ACTION_NAMES`, and `Some(HOST_SCHEMA_HASH)` in `BundleMountOptions` when mounting or reloading an App bundle.

```rust,ignore
let bindings = Bindings::bind(&bundle, &mut store)?;
let paths = bindings.paths.extern_paths();
let mut mount = bundle.mount(
    Entries::HUD,
    &mut tree,
    &mut store,
    BundleMountOptions::default()
        .with_extern_paths(&paths)
        .with_actions(HOST_ACTION_NAMES)
        .with(|options| options.host_schema_hash = Some(HOST_SCHEMA_HASH)),
)?;
```

- `ENTRY_PORTS` gives the verified IDs, kind, flags, and type hashes for parameters, events and outputs. An output ID can be passed to `MountedBundle::output`.
- Writable externs expose typed setters via `bindings.paths.writer(&mut store)`. Read-only handles provide `get` and `id`. `ViewModel::bind(&bundle, &mut store)` provides host setters for public externs, including those that are read-only from Fret. `sync_to_store` publishes only dirty fields and retains rejected and pending fields for retry. Call `sync_from_store` after external writes to refresh clean fields whose revisions changed. Queued host values take precedence.
- Scalar types use `UiValueCodec`. Extern handles and the ViewModel check the ABI domains for `Ratio`, `RatioScale`, `Length`, and `Size`. `Size` also accepts `Length::Auto` and `Length::MaxContent` for layout. Linked record, enum, list and nullable types have generated conversions. Records encode in verified field order. Enums use numeric tags and, for payload variants, an ordinal tag/payload pair. Text fields use ordinary `String` bindings. Keep sensitive values out of action payloads.
- `bindings.decode_action(&event)` validates the payload of a known `UiAction::Trigger`. `Action::from_envelope`, `Action::from_json`, `Action::from_js_safe_json` and `Action::into_envelope` use the generated shape. Unit actions preserve an absent payload, nullable actions preserve explicit null, and named arguments use `ActionWirePayload::Fields`.
- `Options::path_names`, `Options::action_names` and `Options::path_types` customize host identifiers and scalar `UiValueCodec` types. Bindgen rejects known Rust types that are incompatible with the declared Fret ABI and leaves type alias resolution to the Rust compiler. `Options::edition` controls Rust keyword handling. Use `Options::engine_schema` or `generate_with_descriptor_catalog` to check registered runtime descriptors.

## Settle host edits

After mounting, call `Bindings::bind_mount(&mount, &tree, &mut store)` once per instance. Rebind when replacing the instance or its claimed inout ports. `MountSettleContext` resolves projected fields at dispatch, including new row lenses and fields introduced by in-place reload. Custom backends supporting projections should implement `SettleBackend::resolve_write_lens` using their live store and check that the root belongs to their mount. `panel_ports()` on a `Panel` binding gives typed IDs for parameter, event and output access. Pass `bindings.panel_ports().unwrap().result.id` to `MountedBundle::output`. `Bindings::verify_mount` checks the fingerprint without claiming ports.

Use `bindings.settle_write(&mut backend, action, |ctx, intent| ...)` with a `MountSettleContext` or another `SettleBackend`. Match `WriteIntent` and consume each `Edit` using `commit_only`, `preview`, `reject` or `defer_until_commit`. `WriteLens::settle_commit_only` stages a typed record and acknowledges its normalized leaf. Use `settle_subpath` to specify fields and row indices explicitly. Record fields become ordinal steps in canonical storage. A handler error is acknowledged once. Unknown paths and mismatched schemas return `UnmatchedMount`.

Numeric field handlers receive a tentative scalar computed from the current projection. Mixed nullable inputs stay absent. When the tentative change falls outside the scalar domain the handler receives the current projection. Cancel carries no proposed change and scalar handlers receive a default placeholder. `ctx.mode()` preserves the original operation. For multiple targets or live previews written back into the store, call `ctx.apply_to(start_value)` for each target using its value at gesture begin. Deltas and scale ratios are cumulative. A vector channel routes to the corresponding field variant, such as `PositionWrite::Y`. `ctx.channel()` identifies the component. Settlement merges it into the latest vector and returns the canonical scalar to the controller.

Implement `fret_data::HostTransactionSink<Batch>` on the host's atomic `TransactionSink`. Call `ctx.dispatch_transaction(&mut document, |doc| doc.prepare_batch(ctx))` once per phase with all affected fields in a single batch. The host owns the draft, cancellation and Undo history. The closure runs only for preview and commit. It can read the baselines captured by the sink and return a rejection before any mutation. Use `ctx.surface()`, the seat and transaction ID to identify the gesture. Use the commit receipt to publish the accepted value through the generated edit.

For keyed collections, `ListDelta::apply_to_vec` mutates a host vector in place. Use `delta.try_map(Item::into_ui_value)` to encode just the supplied records, then call `store.apply_list_delta(path, encoded, key_of)` with a key reader for the stored rows. Update and move reuse uniquely owned storage. Insert and remove resize the backing slice.

For sensitive forms, bind `inout value: String` and set `secret: true` on the `text_input` or `text_area`. Mark the backing host path `PathPrivacy::Secret`. Emit a submit trigger without a payload. The host passes the trigger and a `SubmitGrant` to `Bindings::submit_receipt`. The authorized recipient uses `SubmitGrant::consume` with the one-shot `SubmitReceipt`, recipient name and matching transaction to read the value.

Exported scalar tokens such as `Palette.ink` generate `PALETTE_INK` for `mount.resolve_token(&tree, node, PALETTE_INK)`. Material parameters use a 16-byte aligned host ABI record with explicit padding. `to_bytes()` emits zero padding and little-endian fields. Use the renderer's uniform descriptors for GPU-specific packing.

## Synchronize generated source

Call `Generated::write_if_changed` in a build script or use `assert_bindings_in_sync` to verify a checked-in module. A presentation edit that preserves the generated contract keeps the file bytes and modification time. `abi_signatures` exposes stable per-descriptor signatures for ABI comparisons.

```bash
fret bindgen ui/hud.fret --entry Hud --module hud_ui -o src/generated/hud.rs
```

For native hosts, select `TargetLanguage::C99`, `Cpp20` or `CSharp`. Each output embeds the full hash and the verified `EntryPortDesc` records. C and C++ headers expose `EntryPortCount` and emit `EntryPorts` when the count is positive. C# exposes a read-only `EntryPorts` span. Supported public read-only records produce POD declarations that follow the verified `ExternSlotDesc`. Booleans occupy one byte, integers and numbers occupy eight bytes, and colors contain four premultiplied linear `f32` channels. C and C++ headers check size, alignment and field offsets. C# uses explicit field offsets and reports storage alignment in `AbiAlignment`.


## Build a modular workbench

Keep the package under `ui/`. The entry owns the host bus. A facade re-exports the panels, so moving a panel only changes its facade import. Cargo reads the files independently and Fret resolves their imports.

Save `ui/fret.toml` with this entry.

```toml
[package]
name = "workbench"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
```

In `ui/src/main.fret`, expose a writable title and a typed save action.

```fret
@fret(1)
import { Inspector } from "./panels.fret"
extern title: String = "document.title"
action save() = "document.save"
export component Workbench() {
    col {
        Inspector(title: title)
        row(role: .button, a11y_label: "Save") {
            on press => emit save()
            text("Save")
        }
    }
}
```

In `ui/src/panels.fret`, expose only the panel API.

```fret
@fret(1)
export { Inspector } from "./inspector.fret"
```

In `ui/src/inspector.fret`, receive the title as a parameter.

```fret
@fret(1)
export component Inspector(title: String) { text(title) }
```

For a Rust application next to a checkout named `fret`, use these dependencies in `Cargo.toml`.

```toml
[dependencies]
fret-data = { path = "../fret/crates/fret-data" }
fret-core = { path = "../fret/crates/fret-core" }

[build-dependencies]
fret-data = { path = "../fret/crates/fret-data", features = ["source"] }
fret-bindgen = { path = "../fret/kits/fret-bindgen" }
```

In `build.rs`, list every source file and manifest. Add new modules to the list as the project grows.

```rust,no_run
use std::{env, fs, path::PathBuf};
use fret_bindgen::{Options, generate};
use fret_data::UiBlueprint;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut files = Vec::new();
    for path in ["fret.toml", "src/main.fret", "src/panels.fret", "src/inspector.fret"] {
        let input = format!("ui/{path}");
        println!("cargo:rerun-if-changed={input}");
        files.push((path.to_owned(), fs::read(input)?));
    }
    let blueprint = UiBlueprint::from_package_files("", files)?;
    let options = Options::default().with(|o| o.module = Some("workbench".into()));
    let generated = generate(&blueprint, &options)?;
    generated.write_if_changed(PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("ui.rs"))?;
    Ok(())
}
```

Include the generated module at crate scope in `src/main.rs`.

```rust,ignore
include!(concat!(env!("OUT_DIR"), "/ui.rs"));

fn main() {
    println!("{:?}", workbench::HOST_SCHEMA_HASH);
}
```

For checked-in bindings, generate once locally and run the second command in CI. Both commands must use the same flags. Keep the file in LF form on checkout, since `--check` compares exact bytes and never writes. If the check fails, rerun the first command and review the diff.

```sh
fret bindgen ui/src/main.fret --module workbench -o src/generated/ui.rs
fret bindgen ui/src/main.fret --module workbench -o src/generated/ui.rs --check
```

### Check the host contract

Enable the five opt-in usage checks in `ui/fret.toml`. Private declarations can be intentional in shared modules. Use `export(package)` for host declarations shared across modules. The separate `shadowed_slot_fill` check warns by default.

```toml
[lints]
unused_extern = "warn"
dead_action = "warn"
unused_import = "warn"
dead_skin = "warn"
dead_component = "warn"
shadowed_slot_fill = "deny"
```

Before mounting, call `bundle.unseeded_externs("Workbench", &store)?` to find missing keys for this entry. After mounting, `mount.unseeded_externs(&store)?` checks the same template closure. Each result exposes `name()`, `type_id()` and `is_nullable()`. Explicit null counts as a seed.
