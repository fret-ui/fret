## Fret authoring

Load `.agents/skills/fret-authoring/SKILL.md` from the project's pinned Fret
checkout before editing source, skins, themes, or manifests. Use the CLI built
for that revision. Check the control contract with `fret docs <symbol>` and the
pinned schema with `fret check <file.fret> --schema-json`.

- Start each module with `@fret(1)` and place it under an exact lowercase
  `fret.toml`. Use the manifest's dependency names and `[exports]` paths. Add
  `--builtin` when resolving official `@fret_ui/*` packages with the v1 CLI.
- Use `row`, `col`, `flow`, `grid`, `grid_lanes`, `stack`, and `frame` with one `w`/`h` size
  slot per axis. Bound scroll viewports and keep eager loops keyed by stable
  identity. A `@virtual` adapter supplies its own keys.
- Use typed `tokens` and `theme ... for` with lexical `@theme`. Style headless
  controls with pure-static `skin` and single-node `when` predicates. Declare
  public skinning endpoints as `as export part name: Skin<...>` and keep
  controller ownership of focus, semantics, and writes explicit with
  `@wire(headless::<Controller>::<Role>)`.
- Bind required `inout` ports with `<=>`. Use `<=>?` to forward channels to
  `inout?` relays or `inout` ports with a `state(...)` default.
- Bind sensitive fields as `String`. Set `secret: true` on `text_input` or `text_area`
  and mark the backing host path `PathPrivacy::Secret`. Keep plaintext out of
  labels, action payloads and logs. Sandboxed Mods cannot access that path.

With the v1 CLI, run these from the project workspace. Add `--builtin` to
checks and previews that need official registry imports.

```sh
fret fmt path/to/module.fret --check
fret check --list-lints
fret check --explain dead_press_on_primitive
fret check path/to/module.fret -D dead_press_on_primitive --deny-warnings
fret preview path/to/module.fret --check --backend cpu
```

Install offline with `fret skill export --all --out .agents/skills`. Append
`--check` to verify parity. Keep `@flip` on nodes outside skins and choreography.
Scope sibling edge fades with `@scroll_scope`. Route `t(...)` by package `domain`
through `Localizer` and check `fret l10n extract path/to/module.fret --format json`.

Run both gates in the Fret source checkout.

```sh
cargo nextest run -p fret-compiler --test registries -E 'test(/^skill_examples::/)'
cargo nextest run --manifest-path kits/Cargo.toml -p fret-cli --test skill_sync
```

For typed patches, follow the edit and publication contract in the Fret
checkout's `docs/adr/0024-validated-tooling.md`. If using MCP, launch
`fret mcp --workspace .` with the same pinned CLI.
