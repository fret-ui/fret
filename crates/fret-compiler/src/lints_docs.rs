//! Rule-specific help for the compiler registry. Examples are excerpts in the indicated grammar.
use super::LintRuleSpec;

/// Base URL for stable per-rule lint documentation pages.
pub const LINT_DOCS_BASE_URL: &str = "https://fret-ui.dev/docs/lints";

/// Documentation for a lint, including illustrative v1 excerpts.
#[derive(Debug, Default, Clone, Copy)]
#[non_exhaustive]
pub struct LintExplanation {
    /// Why the rule matters.
    pub rationale: &'static str,
    /// Problematic usage.
    pub bad: &'static str,
    /// Corrected usage.
    pub good: &'static str,
    /// Recommended remediation.
    pub fix: &'static str,
}

impl LintRuleSpec {
    /// Stable documentation URL for this lint rule.
    pub fn doc_url(&self) -> String {
        format!("{LINT_DOCS_BASE_URL}/{}", self.name)
    }

    /// Look up the rule's long-form documentation.
    pub fn explanation(&self) -> Option<LintExplanation> {
        Some(match self.name {
            "unknown_lint" => LintExplanation {
                rationale: "A misspelled name silently leaves the intended policy inactive.",
                bad: "@fret(1)\n// [lints] no_raw_duraton = \"deny\"\nexport component Demo() { row() }",
                good: "@fret(1)\n// [lints] no_raw_duration = \"deny\"\nexport component Demo() { row() }",
                fix: "Choose a spelling from --list-lints.",
            },
            "useless_lint_override" => LintExplanation {
                rationale: "Repeating an effective setting obscures which declaration controls it.",
                bad: "@fret(1)\n// -W craft -W dead_skin\nexport component Demo() { row() }",
                good: "@fret(1)\n// -W craft\nexport component Demo() { row() }",
                fix: "Remove the repeated flag or manifest entry.",
            },
            "no_raw_duration" => LintExplanation {
                rationale: "Shared Duration tokens keep @transition and @animation timing consistent across themes. Zero (including 0ms) is allowed for instantaneous feedback, and `role = \"mod\"` packages are exempt because E613 requires static admission-checked durations.",
                bad: "@fret(1)\nskin Hover { @transition(prop: .bg, duration: 80ms) }",
                good: "@fret(1)\ntokens Motion { fast: Duration = 80ms }\nskin Hover { @transition(prop: .bg, duration: $Motion.fast) }",
                fix: "Declare nonzero durations in a token schema, customize them in themes, and reference the tokens from motion directives.",
            },
            "no_raw_interactive_shell" => LintExplanation {
                rationale: "Hand-built click targets bypass shared keyboard, focus and disabled behavior.",
                bad: "@fret(1)\nexport component Demo() {\n    event activate()\n    row { on click => emit self::activate() }\n}",
                good: "@fret(1)\nexport component Demo() {\n    event activate()\n    Button(label: label) { on activate => emit self::activate() }\n}",
                fix: "Use Button or IconButton. Define primitive triggers with a headless controller.",
            },
            "no_hardcoded_builtin_copy" => LintExplanation {
                rationale: "In libraries that declare [i18n], English defaults and labels in public components bypass locale changes.",
                bad: "@fret(1)\nexport component Demo() {\n    text(\"Save\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    text(t(\"save\"))\n}",
                fix: "Localize visible and accessible text or require a translated input from the caller.",
            },
            "conditional_builtin_copy" => LintExplanation {
                rationale: "Visible text and accessible labels in localized libraries can bypass the catalog through a branch or helper return value.",
                bad: "@fret(1)\nexport component Demo(ready: Bool, label: String) { text(ready ? label : \"Try again\") }",
                good: "@fret(1)\nexport component Demo(ready: Bool, label: String) { text(ready ? label : t(\"retry\")) }",
                fix: "Use t(...) for each built-in message or give the helper a localized string input.",
            },
            "redundant_high_contrast_param" => LintExplanation {
                rationale: "A separate flag can become stale when the platform preference changes.",
                bad: "@fret(1)\nexport component Panel(high_contrast: Bool) { row() }",
                good: "@fret(1)\nexport component Panel() { row(opacity: $env.prefers_high_contrast ? 1.0 : 0.8) }",
                fix: "Read the ambient preference or the theme contrast token.",
            },
            "non_square_icon_button" => LintExplanation {
                rationale: "Overriding a single axis can distort the icon hit area.",
                bad: "@fret(1)\nexport component Demo() {\n    IconButton(w: 32dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    IconButton(w: 32dp, h: 32dp)\n}",
                fix: "Supply the same size on both axes or inherit both.",
            },
            "unused_extern" => LintExplanation {
                rationale: "Unused host inputs burden every binding implementation.",
                bad: "@fret(1)\nextern title: String\nexport component Main() { row() }",
                good: "@fret(1)\nextern title: String\nexport component Main() { text(title) }",
                fix: "Read the binding or remove it.",
            },
            "dead_action" => LintExplanation {
                rationale: "Unused actions add unnecessary host dispatch contracts.",
                bad: "@fret(1)\naction save()\nexport component Main() { row() }",
                good: "@fret(1)\naction save()\nexport component Main() { button { on click => emit save() } }",
                fix: "Wire the action to a handler or remove it.",
            },
            "unused_import" => LintExplanation {
                rationale: "Unused names hide the module's actual dependencies.",
                bad: "@fret(1)\nimport { Card, Panel } from \"./cards.fret\"\nexport component Main() { Card() }",
                good: "@fret(1)\nimport { Card } from \"./cards.fret\"\nexport component Main() { Card() }",
                fix: "Remove the unused import.",
            },
            "dead_skin" => LintExplanation {
                rationale: "An unapplied private skin cannot affect rendering.",
                bad: "@fret(1)\nskin Panel { bg: #fff }\nexport component Main() { row() }",
                good: "@fret(1)\nskin Panel { bg: #fff }\nexport component Main() { row(skin: Panel) }",
                fix: "Apply the skin or delete it.",
            },
            "dead_component" => LintExplanation {
                rationale: "An unreferenced private component cannot reach an entry point.",
                bad: "@fret(1)\ncomponent Badge() { row() }\nexport component Main() { col() }",
                good: "@fret(1)\ncomponent Badge() { row() }\nexport component Main() { Badge() }",
                fix: "Use the component or delete its declaration.",
            },
            "shadowed_slot_fill" => LintExplanation {
                rationale: "A later fill can discard content intended for the same slot.",
                bad: "@fret(1)\nexport component Demo() {\n    Card { fill title { text(\"A\") } fill title { text(\"B\") } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    Card { fill title { row { text(\"A\"); text(\"B\") } } }\n}",
                fix: "Combine the children in one fill.",
            },
            "library_breaking_export" => LintExplanation {
                rationale: "Existing imports still resolve the old public name.",
                bad: "@fret(1)\ncomponent Card() { row() }",
                good: "@fret(1)\nexport component Card() { row() }",
                fix: "Keep the original export while migrating callers.",
            },
            "library_breaking_signature" => LintExplanation {
                rationale: "Requiring a previously optional argument breaks callers.",
                bad: "@fret(1)\nexport component Card(active: Bool) { row() }",
                good: "@fret(1)\nexport component Card(active: Bool = false) { row() }",
                fix: "Preserve the old signature and add optional inputs.",
            },
            "library_breaking_slot" => LintExplanation {
                rationale: "Removing a slot invalidates downstream fills.",
                bad: "@fret(1)\nexport component Card() { row() }",
                good: "@fret(1)\nexport component Card() { row { slot title } }",
                fix: "Keep the original slot and payload.",
            },
            "library_slot_field_reordered" => LintExplanation {
                rationale: "Positional consumers can silently read the wrong field.",
                bad: "@fret(1)\nexport component Demo() {\n    row { slot item(last: last, first: first) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row { slot item(first: first, last: last) }\n}",
                fix: "Retain the published order and use named binders.",
            },
            "library_default_changed" => LintExplanation {
                rationale: "Callers that omit the argument receive new behavior.",
                bad: "@fret(1)\nexport component Card(active: Bool = true) { row() }",
                good: "@fret(1)\nexport component Card(active: Bool = false) { row() }",
                fix: "Preserve the published default or plan a migration.",
            },
            "library_breaking_type" => LintExplanation {
                rationale: "Callers depend on the exported field types.",
                bad: "@fret(1)\nexport struct Card { title: Int }",
                good: "@fret(1)\nexport struct Card { title: String }",
                fix: "Restore the field type or introduce a separate type.",
            },
            "library_breaking_part" => LintExplanation {
                rationale: "Downstream skins depend on granted part capabilities.",
                bad: "@fret(1)\nexport component Demo() {\n    row() as export part body: Skin<Paint>\n}",
                good: "@fret(1)\nexport component Demo() {\n    row() as export part body: Skin<Paint, Layout>\n}",
                fix: "Preserve existing parts and grants.",
            },
            "string_semantic_prop" => LintExplanation {
                rationale: "Free-form strings allow misspelled semantic choices.",
                bad: "@fret(1)\nexport component Card(tone: String) { row() }",
                good: "@fret(1)\nexport enum Tone { Quiet, Strong }\nexport component Card(tone: Tone) { row() }",
                fix: "Represent the finite choices with an enum.",
            },
            "positional_slot_fill_cross_package" => LintExplanation {
                rationale: "An upstream field reorder can silently change positional values.",
                bad: "@fret(1)\nexport component Demo() {\n    List { fill item(value) { text(value) } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    List { fill item(label: value) { text(value) } }\n}",
                fix: "Bind public slot fields by name.",
            },
            "unused_dependency" => LintExplanation {
                rationale: "Unused dependencies expand package resolution and version constraints.",
                bad: "@fret(1)\n// [dependencies] cards = \"1.0\"\nexport component Main() { row() }",
                good: "@fret(1)\nimport { Card } from \"cards\"\nexport component Main() { Card() }",
                fix: "Remove the dependency if no module imports it.",
            },
            "unused_workspace_dependency" => LintExplanation {
                rationale: "Unused workspace versions obscure the actual shared dependencies.",
                bad: "@fret(1)\n// [workspace.dependencies] cards = \"1.0\"\nexport component Main() { row() }",
                good: "@fret(1)\n// Member inherits cards\nimport { Card } from \"cards\"\nexport component Main() { Card() }",
                fix: "Remove unused workspace entries or inherit them in a member.",
            },
            "unused_asset_glob" => LintExplanation {
                rationale: "Unreferenced files enlarge the asset bundle.",
                bad: "@fret(1)\n// [assets] include = [\"icons/**\"]\nexport component Main() { row() }",
                good: "@fret(1)\n// Remove the unused include\nexport component Main() { row() }",
                fix: "Narrow the include list to assets the package uses.",
            },
            "unused_font_family" => LintExplanation {
                rationale: "Packing unused fonts adds bytes and font metrics.",
                bad: "@fret(1)\nexport component Demo() {\n    text(title)\n}",
                good: "@fret(1)\nexport component Demo() {\n    text(title, font_family: \"Inter\")\n}",
                fix: "Remove the unused family or reference it in typography.",
            },
            "unused_i18n_key" => LintExplanation {
                rationale: "Translators maintain messages that the application never displays.",
                bad: "@fret(1)\nexport component Demo() {\n    text(\"Save\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    text(t(\"save\"))\n}",
                fix: "Use the canonical key or remove it from all locales.",
            },
            "missing_font_fallback" => LintExplanation {
                rationale: "A single font may omit glyphs needed by other scripts.",
                bad: "@fret(1)\n// Inter has no fallback\nexport component Demo() {\n    text(title, font_family: \"Inter\")\n}",
                good: "@fret(1)\n// Inter declares fallback = [\"Noto Sans\"]\nexport component Demo() {\n    text(title, font_family: \"Inter\")\n}",
                fix: "Configure a fallback chain in fonts.families.",
            },
            "missing_locale_font_override" => LintExplanation {
                rationale: "A locale may require different glyph shapes for shared code points.",
                bad: "@fret(1)\n// No lang_overrides entry\nexport component Demo() {\n    text(title, lang: \"ja\")\n}",
                good: "@fret(1)\n// [fonts.lang_overrides] ja = [\"Noto Sans JP\"]\nexport component Demo() {\n    text(title, lang: \"ja\")\n}",
                fix: "Declare script-appropriate families for supported locales.",
            },
            "overbroad_mod_target_version" => LintExplanation {
                rationale: "Major host changes can invalidate a Mod's assumptions.",
                bad: "@fret(1)\n// [mod] target_version = \">=1.0\"\nexport component Demo() { row() }",
                good: "@fret(1)\n// [mod] target_version = \">=1.0, <2.0\"\nexport component Demo() { row() }",
                fix: "Bound the supported host major version.",
            },
            "portal_only_wrapper_needs_display_contents" => LintExplanation {
                rationale: "Portals leave normal flow, but their empty wrapper still counts as an item when the parent distributes gaps.",
                bad: "@fret(1)\nexport component Demo() {\n    row &host @portal_host(space: .surface, clip: .surface, modal: .none) {\n        col { frame @portal(to: &host) }\n    }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row &host @portal_host(space: .surface, clip: .surface, modal: .none) {\n        col(display: .contents) { frame @portal(to: &host) }\n    }\n}",
                fix: "Set display: .contents on the wrapper or remove it.",
            },
            "empty_stretch_in_fit" => LintExplanation {
                rationale: "An intrinsic parent and a stretch child can depend on each other for size.",
                bad: "@fret(1)\nexport component Demo() {\n    row(w: .fit) { frame(w: 1fr) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(w: .fit) { frame(w: 32dp) }\n}",
                fix: "Give the child an intrinsic minimum or bound the parent.",
            },
            "unbounded_fr_in_intrinsic_flex" => LintExplanation {
                rationale: "A fractional or .fill child on an intrinsic flex main axis projects to flex-basis: 0px and min-size: 0px, causing the child to collapse or under-measure its content.",
                bad: "@fret(1)\nexport component Demo() {\n    col { row { col(w: 1fr) { text(\"$84,120\") } } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    col { row(w: 100%) { col(w: 1fr, overflow: .clip) { text(\"$84,120\") } } }\n}",
                fix: "Give the parent flex container a definite or stretched main-axis size (for example w: 100%, w: .fill, or align_x: .stretch on the enclosing col), or use flex_fit(1) to keep the child's intrinsic minimum size.",
            },
            "unclipped_fr_text_overflow" => LintExplanation {
                rationale: "A main-axis fractional flex item without a positive clamp minimum can shrink below unbreakable text width, allowing unclipped text to paint past its column bounds.",
                bad: "@fret(1)\nexport component Demo() {\n    row(w: 100%) { col(w: 1fr) { text(\"$84,120\") } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(w: 100%) { col(w: 1fr) { text(\"$84,120\", truncate: true) } }\n}",
                fix: "Enable truncate: true or overflow_wrap: .anywhere on the text, add overflow: .clip (or overflow_x: .clip) on the fractional container, add a positive min bound with clamp(min, 1fr, .unbounded), or use w: flex_fit(1).",
            },
            "truncate_with_inline_margin" => LintExplanation {
                rationale: "Inline margins can consume the space required for ellipsis.",
                bad: "@fret(1)\nexport component Demo() {\n    text(title, truncate: true, margin_x: 8dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(pad_x: 8dp) { text(title, truncate: true) }\n}",
                fix: "Move spacing to the parent and allow text to shrink.",
            },
            "unbounded_scroll_viewport" => LintExplanation {
                rationale: "Scrolling requires a finite viewport.",
                bad: "@fret(1)\nexport component Demo() {\n    col(h: .fit) { scroll_view { text(body) } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    col(h: 240dp) { scroll_view(h: .fill) { text(body) } }\n}",
                fix: "Bound the viewport along the scrolling axis.",
            },
            "shrinkable_scroll_child" => LintExplanation {
                rationale: "Stretching content can collapse its scroll extent.",
                bad: "@fret(1)\nexport component Demo() {\n    scroll_view { col(h: .fill) { text(body) } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    scroll_view { col(h: .fit) { text(body) } }\n}",
                fix: "Use intrinsic content sizing on the scrolling axis.",
            },
            "stacked_frame_control_children" => LintExplanation {
                rationale: "Multiple children can overlap in one control cell.",
                bad: "@fret(1)\nexport component Demo() {\n    button { text(title); text(count) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button { row { text(title); text(count) } }\n}",
                fix: "Place siblings in a linear container.",
            },
            "aspect_ratio_overconstrained" => LintExplanation {
                rationale: "Two definite axes leave no dimension for the ratio to determine.",
                bad: "@fret(1)\nexport component Demo() {\n    frame(w: 80dp, h: 80dp, aspect_ratio: 1.0)\n}",
                good: "@fret(1)\nexport component Demo() {\n    frame(w: 80dp, aspect_ratio: 1.0)\n}",
                fix: "Release an axis or remove the ratio.",
            },
            "split_scope_unbounded_lead" => LintExplanation {
                rationale: "An unrestricted divider can collapse a pane.",
                bad: "@fret(1)\nexport component Demo() {\n    row(w: .split_lead)\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(w: clamp(80dp, .split_lead, 320dp))\n}",
                fix: "Set explicit minimum and maximum pane extents.",
            },
            "physical_edge_in_rtl_project" => LintExplanation {
                rationale: "Physical left and right spacing fails to follow reading direction.",
                bad: "@fret(1)\nexport component Demo() {\n    row(pad_left: 8dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(pad_start: 8dp)\n}",
                fix: "Use logical edges or declare an LTR island.",
            },
            "fixed_height_text_leaf" => LintExplanation {
                rationale: "A fixed text box can leave glyphs pinned to its top edge.",
                bad: "@fret(1)\nexport component Demo() {\n    text(title, h: 32dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(h: 32dp, align_y: .center) { text(title) }\n}",
                fix: "Size the parent and let the text measure itself.",
            },
            "narrow_single_line_text" => LintExplanation {
                rationale: "Long localized text can crowd neighboring controls.",
                bad: "@fret(1)\nexport component Demo() {\n    row(w: 96dp) { text(title) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(w: 96dp) { text(title, truncate: true, max_lines: 1) }\n}",
                fix: "Declare the line limit and overflow behavior.",
            },
            "overlay_in_pane_surface" => LintExplanation {
                rationale: "Pane clipping can block popup interaction and dismissal.",
                bad: "@fret(1)\nexport component Demo() {\n    Pane { Overlay() }\n}",
                good: "@fret(1)\nexport component Demo() {\n    stack { Pane(); Overlay() }\n}",
                fix: "Mount the overlay at the overlay root or use a portal.",
            },
            "large_px_layout_literal" => LintExplanation {
                rationale: "Physical pixels shrink logical controls on high-density screens.",
                bad: "@fret(1)\nexport component Demo() {\n    row(w: 64px)\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(w: 64dp)\n}",
                fix: "Use logical units for layout.",
            },
            "manual_rtl_scale_flip_on_icon" => LintExplanation {
                rationale: "A manual flip can reverse an automatically mirrored glyph twice.",
                bad: "@fret(1)\nexport component Demo() {\n    icon { when .rtl { transform: { scale_x: -1.0 } } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    icon(mirror_rtl: true)\n}",
                fix: "Use the icon's direction-aware mirroring policy.",
            },
            "stretched_text_leaf" => LintExplanation {
                rationale: "Vertical stretch leaves single-line text top-aligned.",
                bad: "@fret(1)\nexport component Demo() {\n    row(cross_stretch: true) { text(title) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(align_y: .center) { text(title) }\n}",
                fix: "Center the leaf at its measured height.",
            },
            "unaligned_sized_container" => LintExplanation {
                rationale: "A tall control leaves the caption against one edge.",
                bad: "@fret(1)\nexport component Demo() {\n    button(h: 40dp) { text(title) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button(h: 40dp, align_y: .center) { text(title) }\n}",
                fix: "Center the content on the cross axis.",
            },
            "misplaced_controller_config" => LintExplanation {
                rationale: "Controller configuration must reach the controller root.",
                bad: "@fret(1)\nexport component Demo() {\n    row { frame(disabled: disabled) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(disabled: disabled) { frame() }\n}",
                fix: "Move controller inputs onto the wrapped root.",
            },
            "incompatible_controller_topology" => LintExplanation {
                rationale: "Split panes need a stable linear axis for divider movement.",
                bad: "@fret(1)\nexport component Demo() {\n    flow { slot }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(wrap: false) { slot }\n}",
                fix: "Use a non-wrapping row or column.",
            },
            "int_to_number_precision_loss" => LintExplanation {
                rationale: "Binary64 cannot represent every integer above 2^53 exactly.",
                bad: "@fret(1)\nconst count: Number = 9007199254740993",
                good: "@fret(1)\nconst count: Int = 9007199254740993",
                fix: "Keep exact identifiers and counters as integers.",
            },
            "W_REDUNDANT_INOUT_SHADOW_STATE" => LintExplanation {
                rationale: "An omitted defaulted inout already has writable component-local storage. Duplicating it in a separate state adds storage and puts the reads and writes on separate paths.",
                bad: "@fret(1)\nexport component Demo(inout open: Bool = state(false)) {\n    state local_open: Bool = false\n    let expanded = is_provided(open) ? open : local_open\n    row(visible: expanded)\n}",
                good: "@fret(1)\nexport component Demo(inout open: Bool = state(false)) {\n    row(visible: open)\n}",
                fix: "Remove the duplicate state. Read the defaulted inout directly, forward it as a single <=>? target, and send writes through emit write_intent. Keep presence guards for behavior that should run only when the caller omits the channel.",
            },
            "secret_value_exposed" => LintExplanation {
                rationale: "A secret editor masks only its own presentation. Copies in labels, formatted strings and action payloads remain readable.",
                bad: "@fret(1)\nexport component Login(inout password: String) { col { text_input(value <=> password, secret: true); text(password) } }",
                good: "@fret(1)\nexport component Login(inout password: String) { text_input(value <=> password, secret: true) }",
                fix: "Keep plaintext in the secret editor and submit through a trusted host binding without sending it in action arguments.",
            },
            "unbounded_list_lookup" => LintExplanation {
                rationale: "contains and find_key raise LookupLimit for lists with more than 256 items.",
                bad: "@fret(1)\nexport component Demo(items: List<Int>) { row(disabled: contains(items, 1)) }",
                good: "@fret(1)\nexport component Demo() { row(disabled: contains([1, 2], 1)) }",
                fix: "Use a bounded literal or lookup(table, key) on a KeyedTable<K, V> for constant-time access.",
            },
            "virtual_linear_lookup" => LintExplanation {
                rationale: "Each projected row scans the list again.",
                bad: "@fret(1)\ncomponent Rows() { for item in @virtual(rows, extent: 2rem) { text(find_key(items, .id, item.id)?.label ?? item.label) } }",
                good: "@fret(1)\ncomponent Rows() { for item in @virtual(rows, extent: 2rem) { text(lookup(table, item.id)?.label ?? item.label) } }",
                fix: "Index the values in a KeyedTable<K, V> and call lookup(table, key).",
            },
            "fixed_virtual_row_extent" => LintExplanation {
                rationale: "Fixed rows can clip text after accessibility scaling.",
                bad: "@fret(1)\nexport component Demo() {\n    for item in @virtual(items, extent: 32dp) { Card(item: item) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    for item in @virtual(items, extent: 2rem) { Card(item: item) }\n}",
                fix: "Derive row extent from scalable typography.",
            },
            "nested_scroll_missing_overscroll" => LintExplanation {
                rationale: "Implicit scroll chaining makes boundary gestures ambiguous.",
                bad: "@fret(1)\nexport component Demo() {\n    scroll_view { scroll_view() }\n}",
                good: "@fret(1)\nexport component Demo() {\n    scroll_view { scroll_view(overscroll: .contain) }\n}",
                fix: "Choose an explicit overscroll policy.",
            },
            "scroll_viewport_padded_outside" => LintExplanation {
                rationale: "Let padding scroll with the content so borders and focus rings have clearance at the viewport clip. This rule is opt-in during Freeze A to preserve diagnostic parity. Plan 92 will default it to warn after OverlayScrollBody lands.",
                bad: "@fret(1)\nexport component Demo() {\n    col(h: 240dp, overflow_y: .auto, pad: 8dp) { text(\"Item\") }\n}",
                good: "@fret(1)\nexport component Demo() {\n    col(h: 240dp, overflow_y: .auto) {\n        col(h: .fit, pad: 8dp) { text(\"Item\") }\n    }\n}",
                fix: "Move nonzero pad properties to the inner content and leave the viewport flush.",
            },
            "rtl_mirrored_rotated_icon" => LintExplanation {
                rationale: "Mirroring changes the direction of a rotation.",
                bad: "@fret(1)\nexport component Demo() {\n    icon(mirror_rtl: true, rotate: 90deg)\n}",
                good: "@fret(1)\nexport component Demo() {\n    icon(mirror_rtl: true, rotate: 90deg) { when .rtl { rotate: -90deg } }\n}",
                fix: "Specify the rotation for each direction.",
            },
            "duplicate_or_shadowed_key" => LintExplanation {
                rationale: "Duplicate keys confuse retained identity during updates.",
                bad: "@fret(1)\nexport component Demo() {\n    row { frame(key: \"a\"); frame(key: \"a\") }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row { frame(key: \"a\"); frame(key: \"b\") }\n}",
                fix: "Give each retained node a unique stable key.",
            },
            "for_missing_stable_key" => LintExplanation {
                rationale: "Index-based identity can move state to a different row.",
                bad: "@fret(1)\nexport component Demo() {\n    for item, index in items key index { text(item.title) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    for item in items key item.id { text(item.title) }\n}",
                fix: "Key each row by its stable domain identity.",
            },
            "no_raw_color" => LintExplanation {
                rationale: "Inline colors evade palette and high-contrast overrides.",
                bad: "@fret(1)\nexport component Demo() {\n    row(bg: #123456)\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(bg: $Palette.surface)\n}",
                fix: "Reference a semantic color token.",
            },
            "no_raw_font_size" => LintExplanation {
                rationale: "Local sizes diverge from the typography scale.",
                bad: "@fret(1)\nexport component Demo() {\n    text(title, font_size: 14dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    text(title, font_size: $Type.body)\n}",
                fix: "Use a scalable typography token.",
            },
            "no_raw_radius" => LintExplanation {
                rationale: "Local corner sizes drift from shared geometry.",
                bad: "@fret(1)\nexport component Demo() {\n    frame(radius: 6dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    frame(radius: $Shape.small)\n}",
                fix: "Reference a radius token.",
            },
            "theme_geom_invalidation_hotspot" => LintExplanation {
                rationale: "Changing geometry inside a hot subtree repeatedly invalidates layout.",
                bad: "@fret(1)\nexport component Demo() {\n    for item in items key item.id { row() @theme(apply: large) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    col() @theme(apply: large) { for item in items key item.id { row() } }\n}",
                fix: "Hoist the geometry scope or vary paint alone.",
            },
            "mod_quota_near_default_profile" => LintExplanation {
                rationale: "Small asset increases could exceed a host's admission budget.",
                bad: "@fret(1)\n// Large atlas near the host limit\nexport component Demo() {\n    image(\"atlas.png\")\n}",
                good: "@fret(1)\n// Trim unused atlas regions\nexport component Demo() {\n    image(\"compact.png\")\n}",
                fix: "Reduce textures or other resources near their admission cap.",
            },
            "exit_snapshot_long_duration" => LintExplanation {
                rationale: "Detached visuals hold resources until the exit finishes.",
                bad: "@fret(1)\nexport component Demo() {\n    row() @animation(frames: Fade, duration: 800ms, phase: .exit, track: \"fade\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    row() @animation(frames: Fade, duration: 160ms, phase: .exit, track: \"fade\")\n}",
                fix: "Keep total exit time including delays within 500ms.",
            },
            "hot_list_dynamic_gradient" => LintExplanation {
                rationale: "Per-row gradients consume limited dynamic paint slots.",
                bad: "@fret(1)\nexport component Demo() {\n    for item in items key item.id { row(bg: gradient(item.color)) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    for item in items key item.id { row(bg: $Palette.gradient) }\n}",
                fix: "Share a static gradient or skin.",
            },
            "recursive_component_without_portal" => LintExplanation {
                rationale: "Recursive templates expand the mounted tree at each level. Virtual lists retain only visible rows.",
                bad: "@fret(1)\nexport component Tree() @max_depth(4, remaining as rem) {\n    if rem > 0 { Tree() }\n}",
                good: "@fret(1)\nexport component Tree(rows: VirtualList<String>) {\n    scroll_view(h: 240dp) { for row in @virtual(rows, extent: 24dp) { text(row) } }\n}",
                fix: "Flatten scrolling trees and render the visible rows with @virtual.",
            },
            "unbounded_scroll_for_loop" => LintExplanation {
                rationale: "Eager rows grow memory and layout work with the list.",
                bad: "@fret(1)\nexport component Demo() {\n    scroll_view { for item in items key item.id { Card(item: item) } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    scroll_view { for item in @virtual(items, extent: 2rem) { Card(item: item) } }\n}",
                fix: "Virtualize unbounded data with a stable row extent.",
            },
            "redundant_coalesce_or_opt_chain" => LintExplanation {
                rationale: "A non-null input can never reach the fallback.",
                bad: "@fret(1)\nexport component Demo() {\n    text(title ?? \"Untitled\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    text(title)\n}",
                fix: "Remove the optional operation on a required value.",
            },
            "unreachable_match_arm" => LintExplanation {
                rationale: "Earlier patterns already cover the remaining values.",
                bad: "@fret(1)\nexport component Demo() {\n    text(match flag { _ => \"Any\", true => \"On\" })\n}",
                good: "@fret(1)\nexport component Demo() {\n    text(match flag { true => \"On\", _ => \"Any\" })\n}",
                fix: "Move specific patterns before the catch-all.",
            },
            "visual_from_shadows_interactive_pseudo" => LintExplanation {
                rationale: "Redirected state can hide local pointer feedback.",
                bad: "@fret(1)\nexport component Demo() {\n    button() @visual_from(&other, .hover) { when .hover { bg: #fff } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button { when .hover { bg: #fff } }\n}",
                fix: "Apply interaction feedback at the state owner.",
            },
            "pressed_shadowed_by_selection" => LintExplanation {
                rationale: "Selection paint can mask the press response.",
                bad: "@fret(1)\nskin Chip { when .pressed { bg: #aaa } when .selected { bg: #bbb } }",
                good: "@fret(1)\nskin Chip { when .selected { bg: #bbb } when .pressed { bg: #aaa } }",
                fix: "Keep pressed feedback visible on selected controls.",
            },
            "pressed_shadowed_by_state" => LintExplanation {
                rationale: "A later state can erase tactile feedback.",
                bad: "@fret(1)\nskin Key { when .pressed { bg: #aaa } when .hover { bg: #bbb } }",
                good: "@fret(1)\nskin Key { when .hover { bg: #bbb } when .pressed { bg: #aaa } }",
                fix: "Give the pressed value precedence when both states apply.",
            },
            "border_color_without_border_width" => LintExplanation {
                rationale: "Color alone cannot paint a zero-width border.",
                bad: "@fret(1)\nskin Ring { when .hover { border_color: #fff } }",
                good: "@fret(1)\nskin Ring { border: { width: 1dp, color: #0000 }; when .hover { border_color: #fff } }",
                fix: "Reserve a resting border width.",
            },
            "W_READONLY_INOUT_BINDING" => LintExplanation {
                rationale: "A one-way argument disables writeback, including the local state default.",
                bad: "@fret(1)\ncomponent Panel(inout open: Bool = state(false)) { row }\nexport component Demo() { Panel(open: true) }",
                good: "@fret(1)\ncomponent Panel(inout open: Bool = state(false)) { row }\nexport component Demo() { Panel() }",
                fix: "Use <=> with writable state or omit the argument to keep local state.",
            },
            "dead_press_on_primitive" => LintExplanation {
                rationale: "A passive primitive cannot project the button's press state.",
                bad: "@fret(1)\nexport component Demo() {\n    frame { when .pressed { bg: #fff } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button { when .pressed { bg: #fff } }\n}",
                fix: "Move the visual rule to the interactive control.",
            },
            "live_region_label_masks_body" => LintExplanation {
                rationale: "An explicit name can prevent announcement of changing status text.",
                bad: "@fret(1)\nexport component Demo() {\n    row(a11y_label: \"Status\") { text(status) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row { text(status) }\n}",
                fix: "Let the live region expose its dynamic text.",
            },
            "dead_hit_none_pseudo" => LintExplanation {
                rationale: "Disabled hit testing prevents pointer feedback.",
                bad: "@fret(1)\nexport component Demo() {\n    row(hit: .none) { button { when .hover { bg: #fff } } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row { button { when .hover { bg: #fff } } }\n}",
                fix: "Restore hit testing or move the rule to a hit target.",
            },
            "state_border_width_shift" => LintExplanation {
                rationale: "Changing border thickness moves surrounding content.",
                bad: "@fret(1)\nskin Key { border_width: 1dp; when .hover { border_width: 2dp } }",
                good: "@fret(1)\nskin Key { border_width: 1dp; when .hover { border_color: #fff } }",
                fix: "Keep border width constant across states.",
            },
            "border_color_masked_by_gradient" => LintExplanation {
                rationale: "Border gradient paint takes precedence over a solid border color.",
                bad: "@fret(1)\nskin Key { border_width: 1dp; border_gradient: linear_gradient(0deg, [(#fff, 0%), (#000, 100%)]); when .hover { border_color: #fff } }",
                good: "@fret(1)\nskin Key { border_width: 1dp; border_gradient: linear_gradient(0deg, [(#fff, 0%), (#000, 100%)]); when .hover { border_color: #fff; border_gradient: null } }",
                fix: "Clear the resting gradient or give the state its own gradient feedback.",
            },
            "unbounded_popup_width" => LintExplanation {
                rationale: "A fixed popup can extend past a narrow viewport.",
                bad: "@fret(1)\nexport component Demo() {\n    Popup(w: 400dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    Popup(w: clamp(0dp, 400dp, 100vw))\n}",
                fix: "Cap the preferred width at the available viewport.",
            },
            "unbounded_popup_content_width" => LintExplanation {
                rationale: "Fixed content can force an otherwise bounded popup off screen.",
                bad: "@fret(1)\nexport component Demo() {\n    Popup { row(w: 480dp) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    Popup { row(w: .fill) }\n}",
                fix: "Let popup content shrink within its viewport.",
            },
            "unemitted_component_event" => LintExplanation {
                rationale: "Callers can subscribe to an event that never fires.",
                bad: "@fret(1)\nexport component Demo() {\n    event close()\n    button()\n}",
                good: "@fret(1)\nexport component Demo() {\n    event close()\n    button { on click => emit self::close() }\n}",
                fix: "Emit the public event on activation or remove it.",
            },
            "hover_overrides_selection_state" => LintExplanation {
                rationale: "Hover can hide which option is currently selected.",
                bad: "@fret(1)\nskin Item { when .selected { bg: #aaa } when .hover { bg: #bbb } }",
                good: "@fret(1)\nskin Item { when .selected { bg: #aaa } when .hover && !.selected { bg: #bbb } }",
                fix: "Preserve selection paint or design a combined state.",
            },
            "non_hc_disabled_dashed_border" => LintExplanation {
                rationale: "Dashed disabled cues can add unwanted visual noise in normal contrast.",
                bad: "@fret(1)\nskin Item { when .disabled { border_style: .dashed } }",
                good: "@fret(1)\nskin Item { when .disabled && $env.prefers_high_contrast { border_style: .dashed } }",
                fix: "Limit the dashed cue to high contrast.",
            },
            "deprecated_aria_hidden_prop" => LintExplanation {
                rationale: "Decorative nodes have a dedicated accessibility policy.",
                bad: "@fret(1)\nexport component Demo() {\n    frame(aria_hidden: true)\n}",
                good: "@fret(1)\nexport component Demo() {\n    frame(a11y: .decorative)\n}",
                fix: "Use the decorative accessibility mode.",
            },
            "redundant_accessible_role" => LintExplanation {
                rationale: "Duplicate roles announce one action twice.",
                bad: "@fret(1)\nexport component Demo() {\n    row(role: .button) { button() }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row { button() }\n}",
                fix: "Let the controller publish its role.",
            },
            "nested_interactive_control" => LintExplanation {
                rationale: "Nested targets compete for focus and activation.",
                bad: "@fret(1)\nexport component Demo() {\n    button { button() }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row { button(); button() }\n}",
                fix: "Place independent actions side by side.",
            },
            "small_coarse_touch_target" => LintExplanation {
                rationale: "A small hit area is difficult to acquire with touch.",
                bad: "@fret(1)\nexport component Demo() {\n    button(w: 24dp, h: 24dp)\n}",
                good: "@fret(1)\nexport component Demo() {\n    button(w: 44dp, h: 44dp)\n}",
                fix: "Provide at least 44dp for coarse pointers.",
            },
            "invalid_a11y_relation_ref" => LintExplanation {
                rationale: "A string cannot resolve a scoped accessibility target.",
                bad: "@fret(1)\nexport component Demo() {\n    button(labelled_by: \"title\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    button(labelled_by: &title)\n}",
                fix: "Use a handle in the current scope.",
            },
            "icon_only_control_missing_a11y_label" => LintExplanation {
                rationale: "An icon alone provides no spoken action name.",
                bad: "@fret(1)\nexport component Demo() {\n    button { icon() }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button(a11y_label: label) { icon() }\n}",
                fix: "Supply a localized label or relation.",
            },
            "overlay_dismiss_deadlock" => LintExplanation {
                rationale: "A read-only open state can trap users in an overlay.",
                bad: "@fret(1)\nexport component Demo() {\n    Overlay(open: visible)\n}",
                good: "@fret(1)\nexport component Demo() {\n    Overlay(open: visible) { on dismiss => emit self::close() }\n}",
                fix: "Provide a dismiss route and a single trigger.",
            },
            "stale_change_prop_emit" => LintExplanation {
                rationale: "The enclosing value still holds the previous input during change dispatch.",
                bad: "@fret(1)\nexport component Demo() {\n    Editor { on change(next) => emit self::change(value) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    Editor { on change(next) => emit self::change(next) }\n}",
                fix: "Forward the event payload.",
            },
            "unprojected_control_pseudo" => LintExplanation {
                rationale: "A control part cannot react to states it never receives.",
                bad: "@fret(1)\nexport component Demo() {\n    button { when .checked { bg: #fff } }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button { when .pressed { bg: #fff } }\n}",
                fix: "Use a projected state or target the owning part.",
            },
            "dead_disabled_child_color" => LintExplanation {
                rationale: "Explicit child ink masks inherited disabled feedback.",
                bad: "@fret(1)\nexport component Demo() {\n    button { text(title, color: #fff) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    button { text(title) }\n}",
                fix: "Inherit the control ink or define disabled child ink.",
            },
            "clipped_fixed_dp_text_container" => LintExplanation {
                rationale: "A fixed clipped box can hide enlarged glyphs.",
                bad: "@fret(1)\nexport component Demo() {\n    row(h: 24dp, clip: true) { text(title) }\n}",
                good: "@fret(1)\nexport component Demo() {\n    row(h: .fit) { text(title) }\n}",
                fix: "Allow the container to grow with text.",
            },
            "desynced_bg_color_transition" => LintExplanation {
                rationale: "A delayed background can temporarily reduce contrast with instant foreground changes.",
                bad: "@fret(1)\nskin Key { @transition(prop: .bg, duration: 120ms); when .hover { color: #fff; bg: #000 } }",
                good: "@fret(1)\nskin Key { @transition(prop: .bg, duration: 0ms); when .hover { color: #fff; bg: #000 } }",
                fix: "Synchronize the foreground and background change.",
            },
            "implicit_icon_color" => LintExplanation {
                rationale: "A fixed default icon ink can lose contrast on themed surfaces.",
                bad: "@fret(1)\nexport component Demo() {\n    Icon(name: glyph)\n}",
                good: "@fret(1)\nexport component Demo() {\n    Icon(name: glyph, color: $Palette.foreground)\n}",
                fix: "Pass a semantic color or null for inherited ink.",
            },
            "border_start_text_clearance" => LintExplanation {
                rationale: "A visible inline-start border without positive start padding causes label glyphs to collide directly with the border stroke.",
                bad: "@fret(1)\nexport component Demo(indent: Length = 0dp) {\n    row(pad_start: indent, border_start_width: 2px, border_start_color: #3B82F6) { text(\"Exposure\") }\n}",
                good: "@fret(1)\nexport component Demo(indent: Length = 0dp) {\n    row(pad_start: indent + 8dp, border_start_width: 2px, border_start_color: #3B82F6) { text(\"Exposure\") }\n}",
                fix: "Add a positive pad_start, pad_x, or pad floor so text never touches the inline-start border.",
            },
            "resize_handle_discoverability" => LintExplanation {
                rationale: "Narrow (< 10dp) or invisible-at-rest resize and drag handles force users into blind pixel hunting.",
                bad: "@fret(1)\nexport component Demo() {\n    frame(w: 8dp, h: 100%, bg: #00000000, cursor: .col_resize) {}\n}",
                good: "@fret(1)\nexport component Demo() {\n    frame(w: 12dp, h: 100%, bg: #00000000, cursor: .col_resize) {\n        frame(w: 1px, h: 18dp, bg: #3A3A3A, hit: .none) {}\n    }\n}",
                fix: "Ensure the handle hit target (size + 2 * hit_slop) is at least 10dp and render a subtle resting hairline or grip indicator.",
            },
            "mod_breaking_part_removed" => LintExplanation {
                rationale: "Renaming a part leaves installed overrides stale.",
                bad: "@fret(1)\nexport component Demo() {\n    row() as export part panel: Skin<Paint>\n}",
                good: "@fret(1)\nexport component Demo() {\n    row() as export part body: Skin<Paint>\n}",
                fix: "Retain the published part name.",
            },
            "mod_breaking_cap_narrowed" => LintExplanation {
                rationale: "Removing a capability can roll back existing Mods.",
                bad: "@fret(1)\nexport component Demo() {\n    row() as export part body: Skin<Paint>\n}",
                good: "@fret(1)\nexport component Demo() {\n    row() as export part body: Skin<Paint, Typography>\n}",
                fix: "Keep the original grant or version the change.",
            },
            "mod_breaking_token_abi" => LintExplanation {
                rationale: "An imported token must keep its schema and type.",
                bad: "@fret(1)\nexport tokens Palette { accent: Length = 4dp }",
                good: "@fret(1)\nexport tokens Palette { accent: Color = #fff }",
                fix: "Add a new token and preserve the old type.",
            },
            "app_breaking_entry_event_changed" => LintExplanation {
                rationale: "Callers may subscribe to this event by name and depend on its payload fields and types.",
                bad: "@fret(1)\nexport component Main() { event edit(value: String)\n    row()\n}",
                good: "@fret(1)\nexport component Main() { event edit(value: Int)\n    event edit_text(value: String)\n    row()\n}",
                fix: "Keep the previous event name and payload or add a new event name for the revised payload.",
            },
            "app_breaking_entry_param_removed" => LintExplanation {
                rationale: "Hosts may still pass the removed input.",
                bad: "@fret(1)\nexport component Main() { row() }",
                good: "@fret(1)\nexport component Main(title: String) { text(title) }",
                fix: "Restore the original entry parameter.",
            },
            "app_breaking_entry_param_type_changed" => LintExplanation {
                rationale: "A changed entry type rejects existing host values.",
                bad: "@fret(1)\nexport component Main(count: String) { row() }",
                good: "@fret(1)\nexport component Main(count: Int) { row() }",
                fix: "Keep the published parameter type.",
            },
            "app_breaking_entry_param_required" => LintExplanation {
                rationale: "Existing hosts omit newly introduced arguments.",
                bad: "@fret(1)\nexport component Main(active: Bool) { row() }",
                good: "@fret(1)\nexport component Main(active: Bool = false) { row() }",
                fix: "Give new entry parameters defaults.",
            },
            "app_breaking_entry_removed" => LintExplanation {
                rationale: "Host lookups depend on the public entry name.",
                bad: "@fret(1)\ncomponent Main() { row() }",
                good: "@fret(1)\nexport component Main() { row() }",
                fix: "Preserve the exported entry.",
            },
            "app_entry_snapshot_incomplete" => LintExplanation {
                rationale: "Incomplete baselines cannot verify entry compatibility.",
                bad: "@fret(1)\n// Baseline omits Main\nexport component Main() { row() }",
                good: "@fret(1)\n// Baseline includes Main and its inputs\nexport component Main() { row() }",
                fix: "Regenerate the baseline from the complete released package.",
            },
            "app_breaking_host_slot_removed" => LintExplanation {
                rationale: "Hosts require a guaranteed attachment point.",
                bad: "@fret(1)\nexport component Demo() {\n    if visible { host_slot(key: \"panel\") }\n}",
                good: "@fret(1)\nexport component Demo() {\n    host_slot(key: \"panel\")\n}",
                fix: "Keep the original host slot unconditional.",
            },
            "app_material_abi_changed" => LintExplanation {
                rationale: "A shader parameter change can invalidate host material bindings.",
                bad: "@fret(1)\nexport component Demo() {\n    frame() @material(\"panel_v2\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    frame() @material(\"panel\")\n}",
                fix: "Preserve the published shader and parameter layout or migrate the host.",
            },
            "host_schema_hash_changed" => LintExplanation {
                rationale: "Generated host bindings depend on the host schema hash.",
                bad: "@fret(1)\nextern count: String",
                good: "@fret(1)\nextern count: Int",
                fix: "Rebuild host bindings after deliberate schema changes.",
            },
            "code_block_multiline_line_numbers" => LintExplanation {
                rationale: "`CodeBlock` renders a plain `code` string as a single line row; enabling `show_line_numbers: true` on a multiline string produces only a single line number `1` instead of per-line numbering.",
                bad: "@fret(1)\nexport component Demo() {\n    CodeBlock(code: \"line1\\nline2\", show_line_numbers: true)\n}",
                good: "@fret(1)\nexport component Demo() {\n    CodeBlock(lines: [{ number: 1, text: \"line1\" }, { number: 2, text: \"line2\" }], show_line_numbers: true)\n}",
                fix: "Pass structured `lines: List<CodeLine>` when displaying multiline code with `show_line_numbers: true`, or omit `show_line_numbers`.",
            },
            "tree_view_branch_missing_expand_handler" => LintExplanation {
                rationale: "Declarative `TreeView` items with `branch: true` display disclosure chevrons whose expand/collapse state is driven by the caller's `on toggle_expand` handler; omitting the handler makes every chevron click a no-op.",
                bad: "@fret(1)\nexport component Demo() {\n    TreeView(items: [{ id: 1u64, label: \"src\", depth: 0, branch: true, expanded: true }])\n}",
                good: "@fret(1)\nexport component Demo() {\n    TreeView(items: [{ id: 1u64, label: \"src\", depth: 0, branch: true, expanded: true }]) {\n        on toggle_expand(key) => {}\n    }\n}",
                fix: "Attach an `on toggle_expand(key) => ...` handler on `TreeView` to toggle the branch's expanded state.",
            },
            "attached_trigger_missing_activate" => LintExplanation {
                rationale: "Overlay triggers with `attached: true` delegate click activation to their wrapped child control; wrapping a `Button` or `IconButton` without an `on activate` handler produces a clickable button that never opens the overlay.",
                bad: "@fret(1)\nexport component Demo() {\n    PopoverTrigger(attached: true) {\n        Button(label: \"Inspect\")\n    }\n}",
                good: "@fret(1)\nexport component Demo() {\n    state open: Bool = false\n    PopoverTrigger(attached: true) {\n        Button(label: \"Inspect\") {\n            on activate => set open = !open\n        }\n    }\n}",
                fix: "Add an `on activate` handler on the wrapped `Button` or `IconButton`, or remove `attached: true` to use the trigger's built-in activation.",
            },
            "click_on_headless_control" => LintExplanation {
                rationale: "Components wrapping `headless::Button`, `headless::Toggle`, `headless::Switch`, or `headless::Checkbox` dispatch pointer and keyboard activation through `on press` / `on change`; handling only raw `on click` leaves keyboard Space/Enter activation dead.",
                bad: "@fret(1)\nexport component Action() wraps headless::Button {\n    event activate()\n    row() @wire(headless::Button::Trigger) {\n        on click => emit self::activate()\n    }\n}",
                good: "@fret(1)\nexport component Action() wraps headless::Button {\n    event activate()\n    row() @wire(headless::Button::Trigger) {\n        on press => emit self::activate()\n    }\n}",
                fix: "Use `on press` on `headless::Button` triggers and `on change` on `headless::Toggle` / `Switch` / `Checkbox` controls instead of raw `on click`.",
            },
            "overlay_open_change_bool" => LintExplanation {
                rationale: "Overlay components with an `open` parameter notify callers of open-state transitions through `event open_change(Bool)`; declaring a zero-argument `event open_change()` drops the next open state and breaks controlled synchronization.",
                bad: "@fret(1)\nexport component Modal(open: Bool = false) {\n    event open_change()\n    col {}\n}",
                good: "@fret(1)\nexport component Modal(open: Bool = false) {\n    event open_change(Bool)\n    col {}\n}",
                fix: "Declare `event open_change(Bool)` so callers receive the new open state.",
            },
            "unitless_length_or_duration_prop" => LintExplanation {
                rationale: "Public component parameters for lengths or durations should use typed `Length` or `Duration` values instead of raw `Int`/`Number` scalars so unit conversions, accessibility text scaling, and design tokens compose safely.",
                bad: "@fret(1)\nexport component Panel(panel_width: Int = 240, delay_ms: Int = 150) {\n    col {}\n}",
                good: "@fret(1)\nexport component Panel(panel_width: Length = 240dp, delay_ms: Duration = 150ms) {\n    col {}\n}",
                fix: "Use `Duration` for `*_ms`, delay, duration, and timeout parameters and `Length` for width, height, gap, margin, radius, padding, offset, and inset parameters.",
            },
            "directional_icon_requires_mirror_rtl" => LintExplanation {
                rationale: "Directional icons such as arrows, chevrons, undo, and redo reverse meaning in right-to-left locales; leaving `mirror_rtl:` implicit makes RTL mirroring easy to overlook.",
                bad: "@fret(1)\nexport component Demo() {\n    NamedIcon(name: \"chevron_right\")\n}",
                good: "@fret(1)\nexport component Demo() {\n    NamedIcon(name: \"chevron_right\", mirror_rtl: true)\n}",
                fix: "Pass explicit `mirror_rtl: true` (or `mirror_rtl: false` if intentionally unmirrored) on directional icon calls.",
            },
            _ => return None,
        })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_builtin_has_actionable_documentation() {
        for rule in super::super::BUILTIN_LINT_RULES {
            let doc = rule
                .explanation()
                .unwrap_or_else(|| panic!("missing help for {}", rule.name));
            for field in [rule.summary, doc.rationale, doc.bad, doc.good, doc.fix] {
                assert!(!field.trim().is_empty(), "{}", rule.name);
            }
            assert!(!rule.doc_url().is_empty(), "{}", rule.name);
            assert_eq!(
                rule.doc_url(),
                format!("{}/{}", super::LINT_DOCS_BASE_URL, rule.name)
            );
            assert_ne!(doc.bad, doc.good, "{}", rule.name);
            for sample in [doc.bad, doc.good] {
                assert!(sample.starts_with("@fret(1)\n"), "{}", rule.name);
                let parsed = fret_syntax::parse(sample);
                assert!(
                    parsed.is_ok(),
                    "{}: {sample}\n{:?}",
                    rule.name,
                    parsed.diagnostics()
                );
            }
        }
    }
}
