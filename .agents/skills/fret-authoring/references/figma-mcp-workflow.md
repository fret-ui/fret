# Compare a Fret Skin with Figma

Use one Figma frame or component and one Fret entry per comparison. Record the frame's node ID, dimensions, variant, variable mode, and relevant states alongside the Fret entry, fixture, and component name.

1. **Capture intent.** Ask Figma MCP for the frame screenshot, design context, and variable definitions (`get_screenshot`, `get_design_context`, `get_variable_defs` where exposed). Collect semantic colors, typography, spacing, radii, constraints, and Auto Layout rules. Inspect hover, press, focus, disabled, and open variants where present. Separate theme-mode tokens from local component choices.
2. **Author the `@fret(1)` skin.** Map variables to typed `export tokens ... as <alias>` tables and derived `export theme <mode> for ...` overrides (`$alias.surface.panel`, `$alias.text.primary`, `$alias.border.focus`), using pure-static `@theme(patch: { ... })` for local static token adjustments where appropriate. Use the 7 flat layout topologies (`row`, `col`, `flow`, `grid`, `grid_lanes`, `stack`, `frame`), single-slot `w`/`h` (`1fr`, `.fit`, `.fill`, `clamp(...)`), typed tracks (`minmax(...)`, `1fr`), logical edges (`pad_start`/`pad_end`), paint-domain `radius: .concentric` / `.parent_radius`, and pure `@item_group` for joined strips. Bind headless controllers via `wraps headless::<Control>` + `@wire(headless::<Control>::<Role>)` (`fret docs <tag>`) with typed Prelude dot-enums, keep visual `as export part <name>: Skin<...>` surfaces strictly separate, express states with pure-static `skin` CVA `match` + 3-tier `when`/`else when` ladders (and `&handle.<state>` / same-tree `state_scope`), rely on rendered-host slot typography with `.inherit`/`.transparent` inside inverted surfaces, and switch palettes via `@theme(apply: ...)`. Treat Figma's layer bounds and generated code as reference evidence for authoring `.fret`.
3. **Render a matched fixture.** Run `fret check --list-lints` to choose project gates, then render with the same content, size, density, direction, and palette as the Figma frame:

   ```sh
   fret fmt screen.fret
   fret check screen.fret --builtin --entry Screen -D dead_press_on_primitive --deny-warnings
   fret preview screen.fret --builtin --entry Screen --data fixture.json --size 960x640 --theme dark --scale 1 --backend cpu --check --format json --out screen.png
   ```

   Adjust the entry name and dimensions to match the frame, and use `--data` when the entry reads host `extern` values. For an MCP loop, start `fret mcp --workspace <project-dir>`, discover tools with `tools/list`, and pair `check` and `preview_check` carefully: note that `check` reads on-disk source while `preview_check` evaluates the active `patch_sandbox` draft when one is open. Always record which source revision (disk vs. `patch_sandbox` draft) produced each diagnostic report and preview PNG so comparisons never mix two revisions.

4. **Compare and iterate.** Compare alignment, spacing, concentric radius clearance, line wrapping, focus rings, and contrast at the matched size. Check narrow widths, RTL, and 2× text scale (`rem` + `RatioScale`). Replay interaction and focus paths in a host when static preview reports limited coverage. Keep the final references alongside the fixture and document any intentional differences.

[Syntax quick reference](ebnf-quickref.md) | [Complete recipes](recipes.md)

Map continuous corners to `corner_smoothing`, use `radius: .concentric` / `.parent_radius` for nested cards/pills, and inspect `text_gradient`, `border_gradient`, masks, `filter_blur`, and `drop_shadow` against the composited reference. Compare `@scroll_scope` fades at both ends and verify that `@flip` snaps under reduced motion. Capture translated `t(...)` copy, inverted-surface `.inherit` slot contrast, and RTL layout independently.
