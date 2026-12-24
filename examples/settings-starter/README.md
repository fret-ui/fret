# Settings starter

Run these commands from this directory with Rust 1.100 or later. The project pins
Fret to `0.1.0` and uses the local checkout so changes to the native host can be
tested before publication.

```sh
cargo run
cargo run --no-default-features --features backend-cpu
cargo run --no-default-features --features backend-wgpu
```

The first two commands use software presentation with system fonts, bundled
fonts, and hot reload. The third selects WGPU with the same application features.
WGPU takes precedence when both backend features are enabled.
The CPU-only dependency closure excludes `wgpu`, `naga`, and `fret-wgpu`.

## Follow the Rust bindings

The build script compiles `ui/fret.toml` and generates Rust types for `bus Settings`.
`AppHost::with_mount` installs the watched `SettingsPage` source. The host seeds
its required externs and checks the live schema with `Bindings::bind_mount`.
`Bindings::settle_write` sends the details switch to a scalar edit and the proxy
switch to a `NetworkDraftWrite` lens. The lens updates `settings.network.proxy`
on commit and acknowledges the control through the hosted surface.

## Try the route stack

- Toggle **Show details** with a click or Tab and Space. The host acknowledges
  the switch commit and the status line reads the value back from the store.
- Open **Network**, toggle **Use proxy**, then choose **Back** or press
  **Alt+Left**. **Stay** keeps the draft. **Discard** resets it and returns to
  Home. Shrink the window and scroll before opening Network to see scroll and
  keyboard focus restored after layout.
- Open **Profile**, then **Open profile again**. Both visits show profile 42.
  Each has its own entry ID, so Back returns to the previous visit.

The host publishes a read-only `SettingsNavigation` value to `settings.nav`.
The keyed loop in `ui/settings.fret` scopes page state to a visit. Rust owns the
history, draft revision and leave receipt. The host checks the live button,
modal opening and event route before accepting a reply. If another edit arrives
while the dialog is open, discard requires fresh consent. The route projection
and proxy reset publish together before the stack commits the pop.

With the app running, change the heading `Settings` or a color in `ui/settings.fret`
and save. The file watcher wakes the host, which reloads the existing mount before
layout. The current switch value survives the edit. Invalid saves report a
diagnostic banner while the last valid UI stays live.

`cargo test --no-default-features --features backend-cpu` exercises keyboard navigation,
draft confirmation, restoration, switch write-back and hot reload on a headless surface.

Run these commands to check the canonical source and render it offscreen with the Fret CLI.

```sh
fret fmt --check ui/settings.fret
fret check ui/settings.fret --deny-warnings
fret preview ui/settings.fret --check --backend cpu --size 420x260 --scale 1 --data ui/preview.json -o preview.png
```

## Copy to a standalone project

Copy this directory and adjust the relative `path` entries to point to your
Fret checkout. After these host features become available in a published release,
update the version pins to that release and remove the `path` entries.
