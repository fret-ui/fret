//! Unified Fret compiler diagnostics (`E1xx`–`E6xx`, `W601`–`W603`) and Cargo-style `[lints]` registry.

use core::fmt;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// Severity emitted to CLI/LSP consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Severity {
    /// Hard compile or ABI error (`E1xx`–`E6xx`, or denied lint).
    Error,
    /// Non-blocking warning (`W601`–`W603`, or warned lint).
    Warning,
}

/// Cargo-compatible lint level configured in `fret.toml [lints]` or `[workspace.lints]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LintLevel {
    /// Suppress warning. Never permitted for hard error codes `E1xx`–`E6xx`.
    Allow,
    /// Emit warning.
    Warn,
    /// Upgrade warning to compile error.
    Deny,
    /// Upgrade warning to compile error and forbid lower-level overrides.
    Forbid,
}

/// Thematic lint groups addressable as group-level entries in `fret.toml [lints]`.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LintGroup {
    /// Package manifest, lockfile, unused dependencies/assets/fonts/i18n, and Mod target SemVer hygiene.
    Manifest,
    /// Single-slot sizing, Taffy constraints, scroll viewports, split scopes, and RTL edges.
    Layout,
    /// Component authoring conventions for text scaling, scrolling, and stable identity.
    Craft,
    /// Mirroring and direction-sensitive presentation.
    Rtl,
    /// Multi-`@theme` geometry invalidation, Mod admission quotas, exit snapshot duration, and 120 Hz hot loops.
    Perf,
    /// Dead nullability and match patterns.
    Security,
    /// Accessibility roles, focus, touch targets, and contrast hooks.
    A11y,
    /// `fret semver-check` host-to-Mod ABI evolution compatibility warnings.
    ModCompat,
    /// `fret api-check` source API compatibility diagnostics for libraries.
    ApiCompat,
}

impl LintGroup {
    /// Canonical `fret.toml` key name for this lint group.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manifest => "manifest",
            Self::Layout => "layout",
            Self::Craft => "craft",
            Self::Rtl => "rtl",
            Self::Perf => "perf",
            Self::Security => "security",
            Self::A11y => "a11y",
            Self::ModCompat => "mod_compat",
            Self::ApiCompat => "api_compat",
        }
    }

    /// Parses a lint group name from `fret.toml [lints]`.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = canonical_name(name);
        match name.as_ref() {
            "manifest" => Some(Self::Manifest),
            "layout" => Some(Self::Layout),
            "craft" => Some(Self::Craft),
            "rtl" => Some(Self::Rtl),
            "perf" => Some(Self::Perf),
            "security" => Some(Self::Security),
            "a11y" => Some(Self::A11y),
            "mod_compat" => Some(Self::ModCompat),
            "api_compat" => Some(Self::ApiCompat),
            _ => None,
        }
    }
}

/// Descriptor for a registered Fret lint rule.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LintRuleSpec {
    pub(crate) name: &'static str,
    pub(crate) group: LintGroup,
    pub(crate) default_level: LintLevel,
    pub(crate) summary: &'static str,
}

impl LintRuleSpec {
    /// Canonical snake_case lint name used in `fret.toml [lints]`.
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// Group to which this rule belongs.
    pub const fn group(&self) -> LintGroup {
        self.group
    }

    /// Default level when not overridden in `fret.toml`.
    pub const fn default_level(&self) -> LintLevel {
        self.default_level
    }

    /// Short summary explaining what the lint checks.
    pub const fn summary(&self) -> &'static str {
        self.summary
    }
}

/// Complete registry of built-in `@fret(1)` lint rules.
pub const BUILTIN_LINT_RULES: &[LintRuleSpec] = &[
    LintRuleSpec {
        name: "unknown_lint",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "a lint setting names an unknown rule or group",
    },
    LintRuleSpec {
        name: "useless_lint_override",
        group: LintGroup::Manifest,
        default_level: LintLevel::Allow,
        summary: "a lint override repeats the effective level",
    },
    LintRuleSpec {
        name: "W_READONLY_INOUT_BINDING",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "one-way input disables writeback on an inout parameter",
    },
    LintRuleSpec {
        name: "no_raw_duration",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a transition or animation uses a nonzero literal duration instead of a motion token",
    },
    LintRuleSpec {
        name: "no_raw_interactive_shell",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a composite builds its own clickable shell or raw button",
    },
    LintRuleSpec {
        name: "no_hardcoded_builtin_copy",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a public component in a library with [i18n] embeds English UI copy",
    },
    LintRuleSpec {
        name: "conditional_builtin_copy",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a branch or helper supplies unlocalized text or an accessible label",
    },
    LintRuleSpec {
        name: "redundant_high_contrast_param",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a Boolean parameter duplicates the ambient contrast preference",
    },
    LintRuleSpec {
        name: "non_square_icon_button",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "an icon-only button sets just one size axis",
    },
    LintRuleSpec {
        name: "unused_extern",
        group: LintGroup::Craft,
        default_level: LintLevel::Allow,
        summary: "a private host binding is never read or written",
    },
    LintRuleSpec {
        name: "dead_action",
        group: LintGroup::Craft,
        default_level: LintLevel::Allow,
        summary: "a private host action is never emitted",
    },
    LintRuleSpec {
        name: "unused_import",
        group: LintGroup::Craft,
        default_level: LintLevel::Allow,
        summary: "an imported name is never used in this module",
    },
    LintRuleSpec {
        name: "dead_skin",
        group: LintGroup::Craft,
        default_level: LintLevel::Allow,
        summary: "a private skin is never applied or spread",
    },
    LintRuleSpec {
        name: "dead_component",
        group: LintGroup::Craft,
        default_level: LintLevel::Allow,
        summary: "a private component is never instantiated",
    },
    LintRuleSpec {
        name: "shadowed_slot_fill",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a fill is shadowed by another fill on the same call",
    },
    LintRuleSpec {
        name: "library_breaking_export",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Deny,
        summary: "a library removes or renames a public package, path, or symbol",
    },
    LintRuleSpec {
        name: "library_breaking_signature",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Deny,
        summary: "a library changes a public parameter, output, or event incompatibly",
    },
    LintRuleSpec {
        name: "library_breaking_slot",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Deny,
        summary: "a library removes a slot or tightens its fill contract",
    },
    LintRuleSpec {
        name: "library_slot_field_reordered",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Warn,
        summary: "a library reorders slot fields while preserving their positional types",
    },
    LintRuleSpec {
        name: "library_default_changed",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Warn,
        summary: "a public library input changes its default expression",
    },
    LintRuleSpec {
        name: "library_breaking_type",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Deny,
        summary: "a library changes an exported type or token schema incompatibly",
    },
    LintRuleSpec {
        name: "library_breaking_part",
        group: LintGroup::ApiCompat,
        default_level: LintLevel::Deny,
        summary: "a library removes a part or narrows a capability grant",
    },
    // Manifest group (Cargo-grade package hygiene)
    LintRuleSpec {
        name: "string_semantic_prop",
        group: LintGroup::Manifest,
        default_level: LintLevel::Allow,
        summary: "an exported component parameter or struct field uses String for a semantic choice",
    },
    LintRuleSpec {
        name: "positional_slot_fill_cross_package",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "a slot from another package is filled with positional binders",
    },
    LintRuleSpec {
        name: "unused_dependency",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "declared package dependency is never imported by any module",
    },
    LintRuleSpec {
        name: "unused_workspace_dependency",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "declared workspace dependency is unused by all workspace members",
    },
    LintRuleSpec {
        name: "unused_asset_glob",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "asset include glob matches files never referenced by any module",
    },
    LintRuleSpec {
        name: "unused_font_family",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "declared font family is never referenced by any token, theme, or component",
    },
    LintRuleSpec {
        name: "unused_i18n_key",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "canonical localization message key is never referenced by t(...)",
    },
    LintRuleSpec {
        name: "missing_font_fallback",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "font family omits a fallback chain for missing scripts",
    },
    LintRuleSpec {
        name: "missing_locale_font_override",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "CJK or script-sensitive locale in [i18n] lacks a matching [fonts.lang_overrides] entry",
    },
    LintRuleSpec {
        name: "overbroad_mod_target_version",
        group: LintGroup::Manifest,
        default_level: LintLevel::Warn,
        summary: "mod target_version spans multiple major host versions",
    },
    // Layout group (single-slot sizing & Taffy traps)
    LintRuleSpec {
        name: "portal_only_wrapper_needs_display_contents",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "a wrapper containing only portals occupies an empty layout slot",
    },
    LintRuleSpec {
        name: "empty_stretch_in_fit",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "fill/fr child placed directly inside a .fit container without a minimum size",
    },
    LintRuleSpec {
        name: "unbounded_fr_in_intrinsic_flex",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "fractional or .fill child on an intrinsic flex main axis collapses or overflows its content",
    },
    LintRuleSpec {
        name: "unclipped_fr_text_overflow",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "unclipped text inside a zero-minimum fractional flex item can overflow when the track shrinks",
    },
    LintRuleSpec {
        name: "truncate_with_inline_margin",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "ellipsis truncation combined with inline margin or missing min: 0px may clip siblings",
    },
    LintRuleSpec {
        name: "unbounded_scroll_viewport",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "scroll_view inside an unconstrained .fit parent has no bounded viewport axis",
    },
    LintRuleSpec {
        name: "shrinkable_scroll_child",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "direct scroll_view content container has automatic or unconstrained stretch sizing on a scroll axis",
    },
    LintRuleSpec {
        name: "stacked_frame_control_children",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "multiple unpositioned children of a built-in control share one frame cell",
    },
    LintRuleSpec {
        name: "aspect_ratio_overconstrained",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "definite width and height make aspect_ratio dead",
    },
    LintRuleSpec {
        name: "split_scope_unbounded_lead",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "split_scope omits explicit min/max clamping bounds or nests redundantly",
    },
    LintRuleSpec {
        name: "physical_edge_in_rtl_project",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "physical left/right edge outside an LTR island in a library or RTL package",
    },
    LintRuleSpec {
        name: "fixed_height_text_leaf",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "explicit fixed or stretch height top-pins the text within its own leaf",
    },
    LintRuleSpec {
        name: "narrow_single_line_text",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "dynamic text in a narrow horizontal bar omits truncation or a single-line limit",
    },
    LintRuleSpec {
        name: "overlay_in_pane_surface",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "an overlay or full-bleed dismiss backdrop is nested in a regular pane surface",
    },
    LintRuleSpec {
        name: "large_px_layout_literal",
        group: LintGroup::Layout,
        default_level: LintLevel::Allow,
        summary: "logical layout metrics use a physical pixel literal greater than 2px",
    },
    LintRuleSpec {
        name: "manual_rtl_scale_flip_on_icon",
        group: LintGroup::Layout,
        default_level: LintLevel::Allow,
        summary: "an icon uses a manual horizontal flip in RTL",
    },
    LintRuleSpec {
        name: "stretched_text_leaf",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "vertical stretch top-pins a single-line text leaf",
    },
    LintRuleSpec {
        name: "unaligned_sized_container",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "a sized single-line control leaves its label or icon at the top edge",
    },
    LintRuleSpec {
        name: "misplaced_controller_config",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "controller configuration property declared as an out port or placed off the wrapped controller root",
    },
    LintRuleSpec {
        name: "incompatible_controller_topology",
        group: LintGroup::Layout,
        default_level: LintLevel::Warn,
        summary: "controller requires a non-wrapping linear layout topology instead of a wrapping flow container",
    },
    LintRuleSpec {
        name: "code_block_multiline_line_numbers",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "CodeBlock passes multiline `code` with `show_line_numbers: true` without `lines`",
    },
    LintRuleSpec {
        name: "tree_view_branch_missing_expand_handler",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "TreeView passes `branch: true` items without an `on toggle_expand` handler",
    },
    LintRuleSpec {
        name: "click_on_headless_control",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "wrapped headless Button/Toggle/Checkbox/Switch handles `on click` instead of keyboard-accessible `on press` / `on change`",
    },
    LintRuleSpec {
        name: "overlay_open_change_bool",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a component with an `open` parameter declares `event open_change()` with no Bool payload",
    },
    LintRuleSpec {
        name: "unitless_length_or_duration_prop",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "an exported component parameter uses unitless Int or Number for a duration or length",
    },
    LintRuleSpec {
        name: "directional_icon_requires_mirror_rtl",
        group: LintGroup::Rtl,
        default_level: LintLevel::Warn,
        summary: "a directional icon omits explicit `mirror_rtl:` handling",
    },
    LintRuleSpec {
        name: "int_to_number_precision_loss",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "an integer promoted to Number exceeds the exact integer range of binary64",
    },
    LintRuleSpec {
        name: "W_REDUNDANT_INOUT_SHADOW_STATE",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "local state duplicates the fallback storage of a defaulted inout",
    },
    LintRuleSpec {
        name: "fixed_virtual_row_extent",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a literal virtual row extent cannot grow with accessibility text scaling",
    },
    LintRuleSpec {
        name: "nested_scroll_missing_overscroll",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a nested scroll_view leaves its overscroll policy implicit",
    },
    LintRuleSpec {
        name: "scroll_viewport_padded_outside",
        group: LintGroup::Craft,
        default_level: LintLevel::Allow,
        summary: "a scroll viewport has padding that belongs on its inner scrolled content",
    },
    LintRuleSpec {
        name: "rtl_mirrored_rotated_icon",
        group: LintGroup::Rtl,
        default_level: LintLevel::Warn,
        summary: "an automatically mirrored icon has a directional rotation without an RTL rotation rule",
    },
    LintRuleSpec {
        name: "duplicate_or_shadowed_key",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "two sibling nodes or an ancestor and descendant use the same literal key",
    },
    LintRuleSpec {
        name: "for_missing_stable_key",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a dynamic for loop omits a stable key or keys by its loop index",
    },
    LintRuleSpec {
        name: "no_raw_color",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a component or skin uses a raw color instead of a design token",
    },
    LintRuleSpec {
        name: "no_raw_font_size",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a component or skin uses a raw font size instead of a design token",
    },
    LintRuleSpec {
        name: "no_raw_radius",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a component or skin uses a raw radius instead of a design token",
    },
    // Perf group (120Hz HUD, multi-@theme & Mod quotas)
    LintRuleSpec {
        name: "secret_value_exposed",
        group: LintGroup::Security,
        default_level: LintLevel::Warn,
        summary: "secret editor content escapes through a public sink",
    },
    LintRuleSpec {
        name: "unbounded_list_lookup",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "list lookup may exceed the 256-item limit",
    },
    LintRuleSpec {
        name: "virtual_linear_lookup",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "a virtual row performs a linear list lookup",
    },
    LintRuleSpec {
        name: "theme_geom_invalidation_hotspot",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "@theme overrides geometry tokens on a high-frequency subtree",
    },
    LintRuleSpec {
        name: "mod_quota_near_default_profile",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "mod static admission quota exceeds 80% of default MountProfile limits",
    },
    LintRuleSpec {
        name: "exit_snapshot_long_duration",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "phase: .exit animation holds detached exiting snapshot for a long duration",
    },
    LintRuleSpec {
        name: "hot_list_dynamic_gradient",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "dynamic gradient constructed inside a repeated loop may exhaust dynamic_gradient_slots",
    },
    LintRuleSpec {
        name: "recursive_component_without_portal",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "bounded recursive component declares no portal",
    },
    LintRuleSpec {
        name: "unbounded_scroll_for_loop",
        group: LintGroup::Perf,
        default_level: LintLevel::Warn,
        summary: "a dynamic list loop inside scroll_view is not virtualized",
    },
    // Security & typing ergonomics group
    LintRuleSpec {
        name: "redundant_coalesce_or_opt_chain",
        group: LintGroup::Security,
        default_level: LintLevel::Warn,
        summary: "optional chaining (?.) or null-coalescing (??) applied to a non-nullable value",
    },
    LintRuleSpec {
        name: "unreachable_match_arm",
        group: LintGroup::Security,
        default_level: LintLevel::Warn,
        summary: "match arm is shadowed by an earlier exhaustive pattern",
    },
    // Accessibility group
    LintRuleSpec {
        name: "visual_from_shadows_interactive_pseudo",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a projected pseudo-state replaces local control feedback",
    },
    LintRuleSpec {
        name: "pressed_shadowed_by_selection",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a selection rule masks pressed paint without intersection feedback",
    },
    LintRuleSpec {
        name: "pressed_shadowed_by_state",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "a later state or data condition masks the pressed background",
    },
    LintRuleSpec {
        name: "border_color_without_border_width",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "a border color has no visible width on the node or its skins",
    },
    LintRuleSpec {
        name: "dead_press_on_primitive",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "a primitive listens for press without a button controller",
    },
    LintRuleSpec {
        name: "live_region_label_masks_body",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "an explicit accessible label masks additional live region content",
    },
    LintRuleSpec {
        name: "dead_hit_none_pseudo",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "an ancestor with hit: .none prevents hover or press feedback",
    },
    LintRuleSpec {
        name: "state_border_width_shift",
        group: LintGroup::Layout,
        default_level: LintLevel::Allow,
        summary: "an interaction state changes border width and shifts layout",
    },
    LintRuleSpec {
        name: "border_color_masked_by_gradient",
        group: LintGroup::Craft,
        default_level: LintLevel::Warn,
        summary: "a resting border gradient masks a state-dependent border color",
    },
    LintRuleSpec {
        name: "unbounded_popup_width",
        group: LintGroup::Layout,
        default_level: LintLevel::Allow,
        summary: "a fixed popup width has no viewport bound",
    },
    LintRuleSpec {
        name: "unbounded_popup_content_width",
        group: LintGroup::Layout,
        default_level: LintLevel::Allow,
        summary: "popup content has a fixed width or a popup has a positive fixed minimum",
    },
    LintRuleSpec {
        name: "unemitted_component_event",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "a component declares an event but never emits it",
    },
    LintRuleSpec {
        name: "hover_overrides_selection_state",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "hover and selection compete for paint without intersection feedback",
    },
    LintRuleSpec {
        name: "non_hc_disabled_dashed_border",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "a disabled rule uses a dashed border outside high contrast",
    },
    LintRuleSpec {
        name: "deprecated_aria_hidden_prop",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a statically hidden node uses aria_hidden: true",
    },
    LintRuleSpec {
        name: "redundant_accessible_role",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "wrapper and inner control publish duplicate interactive accessibility roles",
    },
    LintRuleSpec {
        name: "nested_interactive_control",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "an interactive owner contains another interactive control or role",
    },
    LintRuleSpec {
        name: "small_coarse_touch_target",
        group: LintGroup::A11y,
        default_level: LintLevel::Allow,
        summary: "interactive control hit target is smaller than 44dp for coarse pointer input",
    },
    LintRuleSpec {
        name: "invalid_a11y_relation_ref",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "accessibility relation property expects a scoped &handle reference rather than a string literal",
    },
    LintRuleSpec {
        name: "icon_only_control_missing_a11y_label",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "an icon-only interactive control has no accessible label or relation",
    },
    LintRuleSpec {
        name: "overlay_dismiss_deadlock",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "overlay binds read-only open without a dismiss route or duplicates an exclusive trigger/close part",
    },
    LintRuleSpec {
        name: "attached_trigger_missing_activate",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "attached overlay trigger wraps a Button or IconButton without an `on activate` handler",
    },
    LintRuleSpec {
        name: "stale_change_prop_emit",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a value event forwards the enclosing component's old input instead of the event payload",
    },
    LintRuleSpec {
        name: "unprojected_control_pseudo",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a visual rule needs a pseudo-state its control part cannot receive",
    },
    LintRuleSpec {
        name: "dead_disabled_child_color",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a text or icon color shadows its ancestor's disabled ink",
    },
    LintRuleSpec {
        name: "clipped_fixed_dp_text_container",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a fixed dp or px height clips text as accessibility text scale grows",
    },
    LintRuleSpec {
        name: "desynced_bg_color_transition",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a non-zero background transition lags behind a simultaneous conditional color change",
    },
    LintRuleSpec {
        name: "implicit_icon_color",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "an Icon component call omits `color:` and silently falls back to a fixed default color",
    },
    LintRuleSpec {
        name: "border_start_text_clearance",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a container with a visible inline-start border hosts text without a positive inline-start padding floor",
    },
    LintRuleSpec {
        name: "resize_handle_discoverability",
        group: LintGroup::A11y,
        default_level: LintLevel::Warn,
        summary: "a resize or drag handle has a hit target below 10dp or lacks a visible resting indicator",
    },
    // Mod ABI evolution group (fret semver-check)
    LintRuleSpec {
        name: "mod_breaking_part_removed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Warn,
        summary: "removing or renaming an export part triggers W601 stale-part degradation on existing Mods",
    },
    LintRuleSpec {
        name: "mod_breaking_cap_narrowed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "narrowing export part capabilities triggers W602 whole-package rollback on existing Mods",
    },
    LintRuleSpec {
        name: "mod_breaking_token_abi",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "removing or retyping an exported token or DiscreteEnum triggers E612 rollback on existing Mods",
    },
    LintRuleSpec {
        name: "app_breaking_entry_event_changed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "removing or changing a public event breaks consumers of its payload contract",
    },
    LintRuleSpec {
        name: "app_breaking_entry_param_removed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "removing an entry input breaks hosts that still supply it",
    },
    LintRuleSpec {
        name: "app_breaking_entry_param_type_changed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "narrowing an entry input rejects previously accepted host values",
    },
    LintRuleSpec {
        name: "app_breaking_entry_param_required",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "adding a required input to an existing App entry breaks hosts omitting it",
    },
    LintRuleSpec {
        name: "app_breaking_entry_removed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "removing a public App entry breaks hosts or Mods that refer to its name",
    },
    LintRuleSpec {
        name: "app_entry_snapshot_incomplete",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Warn,
        summary: "a snapshot is missing public entry names, parameter contracts, or facade metadata",
    },
    LintRuleSpec {
        name: "app_breaking_host_slot_removed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Deny,
        summary: "removing a host_slot from an exported entry or making its guaranteed presence conditional breaks host attachments",
    },
    LintRuleSpec {
        name: "app_material_abi_changed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Warn,
        summary: "a shader was added or removed, or its material parameter ABI changed",
    },
    LintRuleSpec {
        name: "host_schema_hash_changed",
        group: LintGroup::ModCompat,
        default_level: LintLevel::Warn,
        summary: "0x0A HostBusBindings changed HostSchemaHash; host Rust/C++ FFI rebuild is required",
    },
];

/// Looks up a registered built-in lint rule by name.
pub fn find_lint_rule(name: &str) -> Option<&'static LintRuleSpec> {
    let name = canonical_name(name);
    BUILTIN_LINT_RULES.iter().find(|r| r.name == name)
}

fn canonical_name(name: &str) -> std::borrow::Cow<'_, str> {
    let name = match name {
        "perf/virtual-linear-lookup" | "perf/virtual_linear_lookup" => "virtual_linear_lookup",
        name => name,
    };
    if name.contains('-') {
        name.replace('-', "_").into()
    } else {
        name.into()
    }
}

#[path = "lints.rs"]
mod overrides;
pub use overrides::suggest_lint;

#[path = "lints_docs.rs"]
mod docs;
pub use docs::{LINT_DOCS_BASE_URL, LintExplanation};

impl LintLevel {
    /// Canonical manifest spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Warn => "warn",
            Self::Deny => "deny",
            Self::Forbid => "forbid",
        }
    }
}

/// Returns whether a key resembles a frozen hard error code (`E1xx`–`E6xx`) that cannot be configured in `[lints]`.
pub fn is_hard_error_code(code: &str) -> bool {
    let bytes = code.as_bytes();
    if bytes.len() >= 4
        && bytes[0] == b'E'
        && (b'1'..=b'6').contains(&bytes[1])
        && bytes[2].is_ascii_digit()
        && bytes[3].is_ascii_digit()
    {
        return bytes.len() == 4 || bytes[4] == b'_';
    }
    false
}

/// Single entry in `[lints]` supporting Cargo's `level` + `priority` ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LintSetting {
    pub(crate) level: LintLevel,
    pub(crate) priority: i32,
}

impl LintSetting {
    /// Sets a lint level and its precedence within the configuration.
    pub const fn new(level: LintLevel, priority: i32) -> Self {
        Self { level, priority }
    }

    /// Configured lint level.
    pub const fn level(&self) -> LintLevel {
        self.level
    }

    /// Evaluation priority (higher priority wins, matching Cargo's `[lints]` semantics; default `0`).
    pub const fn priority(&self) -> i32 {
        self.priority
    }
}

/// Resolved lint configuration for a package (after `[workspace.lints]` inheritance).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedLintConfig {
    groups: FxHashMap<LintGroup, LintSetting>,
    rules: FxHashMap<String, LintSetting>,
}

impl ResolvedLintConfig {
    /// Records a group-level lint setting.
    pub fn set_group(&mut self, group: LintGroup, setting: LintSetting) {
        if !self
            .groups
            .get(&group)
            .is_some_and(|s| s.level == LintLevel::Forbid)
        {
            self.groups.insert(group, setting);
        }
    }

    /// Records a rule-level lint setting.
    pub fn set_rule(&mut self, name: impl Into<String>, setting: LintSetting) {
        let name = canonical_name(&name.into()).into_owned();
        if !self
            .rules
            .get(&name)
            .is_some_and(|s| s.level == LintLevel::Forbid)
        {
            self.rules.insert(name, setting);
        }
    }

    /// Resolves the effective level for a known built-in lint rule, honoring `forbid` and Cargo priority order.
    pub fn effective_level(&self, rule_name: &str) -> Option<LintLevel> {
        let spec = find_lint_rule(rule_name)?;
        let group_cfg = self.groups.get(&spec.group).copied();
        let rule_cfg = self.rules.get(spec.name).copied();
        match (group_cfg, rule_cfg) {
            (None, None) => Some(spec.default_level),
            (Some(g), None) => Some(g.level),
            (None, Some(r)) => Some(r.level),
            (Some(g), Some(r)) => {
                if g.level == LintLevel::Forbid || r.level == LintLevel::Forbid {
                    Some(LintLevel::Forbid)
                } else if r.priority >= g.priority {
                    Some(r.level)
                } else {
                    Some(g.level)
                }
            }
        }
    }
}

/// A secondary source location explaining a compiler diagnostic.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RelatedSpan {
    /// Linked module path.
    pub path: String,
    /// Half-open UTF-8 byte range.
    pub span: (u32, u32),
    /// Why this declaration is relevant.
    pub message: String,
}

/// Secondary locations. Keep the common empty case pointer-sized because
/// manifest helpers return compiler diagnostics directly as errors.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RelatedSpans(Option<Box<DiagnosticContext>>);

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DiagnosticContext {
    span: Option<RelatedSpan>,
    wire: Option<crate::hir::wire_table::WireFailure>,
}

impl RelatedSpans {
    /// Typed attachment failure for hosts that validate authored controllers.
    pub fn wire_failure(&self) -> Option<crate::hir::wire_table::WireFailure> {
        self.0.as_ref()?.wire
    }

    pub(crate) fn set_wire_failure(&mut self, failure: crate::hir::wire_table::WireFailure) {
        self.0.get_or_insert_with(Default::default).wire = Some(failure);
    }

    /// Borrow all related locations in source order.
    pub fn as_slice(&self) -> &[RelatedSpan] {
        self.0.as_deref().map_or(&[], |ctx| ctx.span.as_slice())
    }
}

impl std::ops::Deref for RelatedSpans {
    type Target = [RelatedSpan];
    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl From<RelatedSpan> for RelatedSpans {
    fn from(span: RelatedSpan) -> Self {
        Self(Some(Box::new(DiagnosticContext {
            span: Some(span),
            wire: None,
        })))
    }
}

/// Structured compiler, manifest, or lint diagnostic.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct CompilerDiagnostic {
    /// Declarations related to the primary location.
    pub related_spans: RelatedSpans,
    /// Normative code (`E1xx`–`E6xx`, `W601`–`W603`, or lint rule name).
    pub code: String,
    /// Resolved severity.
    pub severity: Severity,
    /// Package-relative path (e.g., `"fret.toml"`, `"src/workbench.fret"`).
    pub path: String,
    /// Optional UTF-8 byte range inside `path`.
    pub span: Option<(u32, u32)>,
    /// Human-readable description of the issue.
    pub message: String,
    /// Suggested corrective action, when available.
    pub suggestion: Option<String>,
}

impl Default for CompilerDiagnostic {
    fn default() -> Self {
        Self::error("", "", None, "")
    }
}

impl CompilerDiagnostic {
    /// Constructs a hard compile/ABI error (cannot be suppressed by `[lints]`).
    pub fn error(
        code: impl Into<String>,
        path: impl Into<String>,
        span: Option<(u32, u32)>,
        message: impl Into<String>,
    ) -> Self {
        Self {
            code: code.into(),
            severity: Severity::Error,
            path: path.into(),
            span,
            message: message.into(),
            suggestion: None,
            related_spans: RelatedSpans::default(),
        }
    }

    pub(crate) fn with_suggestion(mut self, suggestion: &str) -> Self {
        self.suggestion = Some(suggestion.into());
        self
    }

    /// Emits a lint diagnostic if not configured to `Allow`, upgrading `Deny`/`Forbid` to `Severity::Error`.
    pub fn from_lint(
        config: &ResolvedLintConfig,
        rule_name: &str,
        path: impl Into<String>,
        span: Option<(u32, u32)>,
        message: impl Into<String>,
    ) -> Option<Self> {
        let level = config.effective_level(rule_name)?;
        let severity = match level {
            LintLevel::Allow => return None,
            LintLevel::Warn => Severity::Warning,
            LintLevel::Deny | LintLevel::Forbid => Severity::Error,
        };
        Some(Self {
            code: canonical_name(rule_name).into_owned(),
            severity,
            path: path.into(),
            span,
            message: message.into(),
            suggestion: None,
            related_spans: RelatedSpans::default(),
        })
    }
}

impl fmt::Display for CompilerDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sev = match self.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
        };
        write!(f, "{sev}[{}] ({}): {}", self.code, self.path, self.message)?;
        if let Some(suggestion) = &self.suggestion {
            write!(f, "\n  {suggestion}")?;
        }
        Ok(())
    }
}
