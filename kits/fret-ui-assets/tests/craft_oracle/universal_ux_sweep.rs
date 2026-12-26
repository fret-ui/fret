//! Pillar 4 — Universal Interactive Story UX Sweep (Plan 94 Part 1).
//!
//! Deterministically mounts official `@fret_ui/stories` (`app`, `studio`, `game`, `hud`,
//! `coexistence`) across Light, Dark, High Contrast, RTL, and 2x text-scale modes and exercises
//! interactive controls (buttons, triggers, tabs, toggles, sliders, spinbuttons, splitters,
//! scroll views, text inputs, and controls inside newly opened overlays) while enforcing:
//! - 0 evaluation faults, 0 controller panics, 0 pump/settle errors (strictly un-waivable)
//! - `SingleFocusOracle` (`<= 1` keyboard focus per seat and `<= 1` painted focus ring per active
//!   seat across all layers in non-High-Contrast modes, including gray & low-alpha rings)
//! - `TemporalCraftOracle` (mid-enter overlay opacity `>= 0.99`, delayed-mount & lifecycle checks,
//!   and reference-backed atomic Frame 0 appearance snap requiring actual theme change)
//! - Clipped visible-rect interactive-control overlap detection (including Stack & Absolute peers)
//! - Post-interaction WCAG text contrast (`>= 4.5:1` normal / `>= 7.0:1` High Contrast)
//! - `WakeDemand::Parked` after clearing PRIMARY focus (zero silent Caret exemption; scoped
//!   `WakeReason` exemptions ratcheted for intentionally continuous demos)
//! - Warmed steady-state paint, `pump(16ms)`, and scroll-step heap allocation budgets (`0` allocs)
//!
//! Anti-Goodhart Ratchet: Any genuine legacy defect uncovered in existing stories must be
//! explicitly ticketed in `KNOWN_LEGACY_DEFECTS` with exact `(story, explicit modes, exact
//! triggers, exact target, optional exact count)` identity — zero `"*"` mode wildcards, zero
//! substring matching, zero duplicate coverage, and strict per-mode ratcheting.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use fret_base::{WriteOutcome, WriteRejection};
use fret_core::{
    NodeId, SeatId, UiAction, UiValue, WakeReason, input::PointerPhase, layout::Direction,
    semantics::SemanticsRole,
};
use fret_data::{
    DataStore,
    asset::AssetProvider,
    patch::{CompiledModule, EnvironmentScope, MountOptions},
};
use fret_test::{
    FretTester, InteractiveStorySweep, Output, StorySweepConfig, SweepDefect, SweepDefectKind,
    TemporalCraftOracle, measure_warmed_interaction_allocations, measure_warmed_paint_allocations,
    measure_warmed_pump_allocations,
};
use fret_tooling::stories::{STORY_ENTRY, Story, StoryCatalog};
use fret_ui_assets::BuiltinAssetProvider;

use crate::{craft_harness, package_fixtures};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum SweepMode {
    Light,
    Dark,
    HighContrast,
    Rtl,
    TextScale2x,
}

impl SweepMode {
    const ALL: &[Self] = &[
        Self::Light,
        Self::Dark,
        Self::HighContrast,
        Self::Rtl,
        Self::TextScale2x,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::HighContrast => "high_contrast",
            Self::Rtl => "rtl",
            Self::TextScale2x => "text_scale_2x",
        }
    }

    fn theme_token(self) -> &'static str {
        match self {
            Self::Dark => "dark",
            Self::HighContrast => "high_contrast",
            Self::Light | Self::Rtl | Self::TextScale2x => "light",
        }
    }

    fn direction(self) -> Direction {
        match self {
            Self::Rtl => Direction::Rtl,
            _ => Direction::Ltr,
        }
    }

    fn font_scale(self) -> f32 {
        match self {
            Self::TextScale2x => 2.0,
            _ => 1.0,
        }
    }

    fn high_contrast(self) -> bool {
        matches!(self, Self::HighContrast)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StoryBucket {
    App,
    Studio,
    GameAndHud,
}

impl StoryBucket {
    fn contains(self, story_id: &str) -> bool {
        match self {
            Self::App => story_id.starts_with("app."),
            Self::Studio => story_id.starts_with("studio."),
            Self::GameAndHud => !story_id.starts_with("app.") && !story_id.starts_with("studio."),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TicketKind {
    EvaluationFault,
    DualFocus,
    TranslucentOverlayEnter,
    OverlayLifecycle,
    SiblingOverlap,
    LowTextContrast,
    SpuriousScroll,
    FlushClip,
    UnparkedWake,
    AppearanceSnap,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ObservedDefectKey {
    story_id: String,
    mode: SweepMode,
    kind: TicketKind,
    trigger: String,
    target: String,
    count: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct ObservedDefect {
    story_id: String,
    mode: SweepMode,
    kind: TicketKind,
    trigger: String,
    target: String,
    count: Option<usize>,
    detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LegacyDefectTicket {
    story_id: &'static str,
    /// Explicit non-empty list of modes where this defect MUST still reproduce (zero wildcards).
    modes: &'static [SweepMode],
    kind: TicketKind,
    /// Explicit non-empty list of exact trigger identities producing this defect.
    triggers: &'static [&'static str],
    /// Exact structured target identity (matched by `==`, never substring).
    target: &'static str,
    /// Exact count required when applicable (e.g., exact focus-ring hit count for DualFocus).
    expected_count: Option<usize>,
    owner: &'static str,
    reason: &'static str,
}

#[derive(Debug, Clone, Copy)]
struct ContinuousWakeExemption {
    story_id: &'static str,
    allowed_reasons: &'static [WakeReason],
    reason: &'static str,
}

/// Scoped continuous-animation wake exemptions (ratcheted: each exempted story MUST observe
/// at least one of its declared wake reasons during the sweep, or the suite fails).
const CONTINUOUS_WAKE_EXEMPTIONS: &[ContinuousWakeExemption] = &[
    ContinuousWakeExemption {
        story_id: "app.surfaces",
        allowed_reasons: &[WakeReason::Animation],
        reason: "Skeleton pulse animation runs continuously on app.surfaces",
    },
    ContinuousWakeExemption {
        story_id: "app.craft",
        allowed_reasons: &[WakeReason::Animation],
        reason: "Transfer activity Spinner animation runs continuously when toggled on",
    },
    ContinuousWakeExemption {
        story_id: "app.compound-carousel",
        allowed_reasons: &[
            WakeReason::Controller,
            WakeReason::Animation,
            WakeReason::Transition,
        ],
        reason: "CarouselRoot(autoplay: 3500.0) schedules continuous autoplay ticks",
    },
];

/// Stories where an extreme accessibility mode (e.g., 2x text scale) currently pushes all
/// interactive controls outside the fixed story viewport, leaving 0 reachable controls.
/// Ratcheted: once layout reflow makes controls reachable again, the suite fails until removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ZeroCoverageTicket {
    story_id: &'static str,
    mode: SweepMode,
    owner: &'static str,
    reason: &'static str,
}

const KNOWN_ZERO_COVERAGE_DEFECTS: &[ZeroCoverageTicket] = &[
    ZeroCoverageTicket {
        story_id: "game.tactical-hud",
        mode: SweepMode::HighContrast,
        owner: "Plan 92",
        reason: "hud_high_contrast outline_width=2px expands upper HUD panels by +11.0dp (y=669.7 -> 680.7), pushing all 3 interactive inventory controls 0.7dp past the 680px story viewport (discovered=3, unreachable=3; pre-existing on HEAD efd24baaa1)",
    },
    ZeroCoverageTicket {
        story_id: "game.tactical-hud",
        mode: SweepMode::TextScale2x,
        owner: "Plan 92",
        reason: "2x text scale expands upper HUD blocks past the 680px story viewport, pushing all 3 interactive inventory controls off-screen (discovered=3, unreachable=3)",
    },
];

/// Representative stories with a known legacy steady-state `pump(16ms)` allocation leak.
/// Ratcheted on BOTH sides: fails if allocations regress above `max_expected_allocs` AND fails
/// once fixed to `0` so stale tickets must be deleted immediately.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PumpAllocationTicket {
    story_id: &'static str,
    max_expected_allocs: u64,
    owner: &'static str,
    reason: &'static str,
}

const KNOWN_PUMP_ALLOCATION_DEFECTS: &[PumpAllocationTicket] = &[PumpAllocationTicket {
    story_id: "studio.workspace",
    max_expected_allocs: 64,
    owner: "Plan 94-Part-2",
    reason: "Warmed steady-state pump(16ms) allocates 8 times/frame (64 across 8 frames) on studio.workspace while paint and scroll allocate 0",
}];

/// Display-only stories with zero enabled interactive controls (ratcheted: if interactive controls
/// are later added, the sweep fails until removed from this list).
const DISPLAY_ONLY_STORIES: &[&str] = &[];

/// Explicit non-High-Contrast mode list (Light, Dark, RTL, 2x text scale). Every mode in a
/// ticket's `modes` slice is ratcheted individually — fixing even one mode fails the suite.
const NON_HC_MODES: &[SweepMode] = &[
    SweepMode::Light,
    SweepMode::Dark,
    SweepMode::Rtl,
    SweepMode::TextScale2x,
];

/// Explicitly ticketed genuine legacy defects uncovered by the universal sweep.
/// Every entry is strictly ratcheted per mode, per exact trigger, per exact structured target
/// identity, and (for DualFocus) per exact ring count — zero wildcards and zero substring matches.
const KNOWN_LEGACY_DEFECTS: &[LegacyDefectTicket] = &[
    // =========================================================================
    // Studio DCC Polish (Plan 94-Part-2)
    // =========================================================================
    LegacyDefectTicket {
        story_id: "studio.compound-s1",
        modes: &[SweepMode::Light, SweepMode::Dark, SweepMode::TextScale2x],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-1", "keyboard-tab-2", "keyboard-tab-3"],
        target: "Button:\"Expand or collapse\" + studio_scroll_area_focus",
        expected_count: Some(2),
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea mirrors viewport focus_visible onto studio_scroll_area_focus while an inner TreeOutliner button holds focus, painting two 2dp focus rings simultaneously",
    },
    LegacyDefectTicket {
        story_id: "studio.compound-s1",
        modes: &[SweepMode::HighContrast],
        kind: TicketKind::LowTextContrast,
        triggers: &["initial-mount"],
        target: "\"3D\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "High Contrast '3D' outliner badge renders at 6.72:1 contrast (below WCAG AAA 7.00:1 minimum)",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        modes: &[SweepMode::Light, SweepMode::Rtl, SweepMode::TextScale2x],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-1"],
        target: "Button:\"Expand or collapse\" + studio_scroll_area_focus",
        expected_count: Some(2),
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea paints studio_scroll_area_focus simultaneously with focused TreeOutliner expand button",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        modes: &[SweepMode::Light, SweepMode::Rtl, SweepMode::TextScale2x],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-2"],
        target: "studio_scroll_area_focus + visibility",
        expected_count: Some(2),
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea paints studio_scroll_area_focus simultaneously with focused TreeOutliner visibility toggle",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        modes: &[SweepMode::Light, SweepMode::Rtl, SweepMode::TextScale2x],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-3"],
        target: "lock + studio_scroll_area_focus",
        expected_count: Some(2),
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea paints studio_scroll_area_focus simultaneously with focused TreeOutliner lock toggle",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        modes: &[SweepMode::Dark],
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Command palette\")"],
        target: "studio_command_palette_panel",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Studio CommandPalette command_palette_enter animates opacity 0.0 -> 1.0 (0ms:0.000, 16ms:0.211, 40ms:0.488)",
    },
    LegacyDefectTicket {
        story_id: "studio.tools",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Command palette\")"],
        target: "studio_command_palette_panel",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Studio CommandPalette command_palette_enter animates opacity 0.0 -> 1.0 across light/dark/rtl/2x modes",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::Dark],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-3"],
        target: "Button:\"Scene loaded\" + studio_scroll_area_focus",
        expected_count: Some(2),
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea paints studio_scroll_area_focus simultaneously with focused 'Scene loaded' button in Dark theme",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Clear\" <-> SpinButton:\"Local translation Z\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "At 2x text scale, studio.workspace console Clear button collides with Local translation Z SpinButton (84.1x22.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Scene loaded\" <-> SpinButton:\"Exposure\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "At 2x text scale, studio.workspace Scene loaded status button collides with Exposure SpinButton (170.2x19.6px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Scene loaded\" <-> keyframe",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "At 2x text scale, studio.workspace Scene loaded button collides with inspector keyframe button (24.0x20.6px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Scene loaded\" <-> reset",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "At 2x text scale, studio.workspace Scene loaded button collides with inspector reset button (24.0x20.6px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Texture pack offline\" <-> SpinButton:\"Surface roughness\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "At 2x text scale, studio.workspace Texture pack offline button collides with Surface roughness SpinButton (226.2x22.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Tint\" <-> Button:\"Using local preview\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "At 2x text scale, studio.workspace Tint ColorField collides with Using local preview status button (276.2x33.6px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["Splitter(\"Resize inspector label column\")"],
        target: "Button:\"Clear\" <-> SpinButton:\"Exposure\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Dragging inspector label splitter at 2x text scale collides Clear button with Exposure SpinButton (29.1x22.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["Splitter(\"Resize inspector label column\")"],
        target: "Button:\"Clear\" <-> keyframe",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Dragging inspector label splitter at 2x text scale collides Clear button with keyframe button (22.0x24.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["Splitter(\"Resize inspector label column\")"],
        target: "Button:\"Clear\" <-> reset",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Dragging inspector label splitter at 2x text scale collides Clear button with reset button (24.0x24.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["Splitter(\"Resize inspector label column\")"],
        target: "Button:\"Preview mesh: Choose mesh...\" <-> Button:\"Using local preview\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Dragging inspector label splitter at 2x text scale collides Preview mesh button with Using local preview button (239.6x24.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["Splitter(\"Resize inspector label column\")"],
        target: "Button:\"Scene loaded\" <-> SpinButton:\"Surface roughness\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Dragging inspector label splitter at 2x text scale collides Scene loaded button with Surface roughness SpinButton (191.6x22.0px)",
    },
    LegacyDefectTicket {
        story_id: "studio.workspace",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["Splitter(\"Resize inspector label column\")"],
        target: "Button:\"Texture pack offline\" <-> Button:\"Tint\"",
        expected_count: None,
        owner: "Plan 94-Part-2",
        reason: "Dragging inspector label splitter at 2x text scale collides Texture pack offline button with Tint ColorField (241.6x26.6px)",
    },
    // =========================================================================
    // App Nova (Plan 92)
    // =========================================================================
    LegacyDefectTicket {
        story_id: "app.app-shell",
        modes: NON_HC_MODES,
        kind: TicketKind::DualFocus,
        triggers: &[
            "Splitter(\"Resize Files\")",
            "keyboard-tab-2",
            "keyboard-tab-3",
        ],
        target: "Box + Splitter:\"Resize Files\"",
        expected_count: Some(2),
        owner: "Plan 92",
        reason: "ResizableHandle paints focus outline on BOTH ResizableDividerSkin and mirrored child ResizableGripSkin simultaneously",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        modes: NON_HC_MODES,
        kind: TicketKind::DualFocus,
        triggers: &["Splitter(\"Resize Preview\")", "keyboard-tab-3"],
        target: "Box + Splitter:\"Resize Preview\"",
        expected_count: Some(2),
        owner: "Plan 92",
        reason: "ResizableHandle paints focus outline on BOTH ResizableDividerSkin and mirrored child ResizableGripSkin simultaneously",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Release reviewer\")"],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Save changes\")"],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Toast toast_enter animates opacity 0.0 -> 1.0 on Save changes feedback toast",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Go to\")"],
        target: "command_palette_panel",
        expected_count: None,
        owner: "Plan 92",
        reason: "App CommandPalette modal_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Review progress\")"],
        target: "popover_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Popover popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.compound-choices",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &[
            "Button(\"Options\")",
            "ComboBox(\"Export preset\")",
            "ComboBox(\"Runtime stack\")",
        ],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.compound-choices",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Framework\")"],
        target: "select_options",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Select popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.compound-menus",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Open menu\")"],
        target: "menu_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App DropdownMenu popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-overlays",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &[
            "Button(\"Archive workspace\")",
            "Button(\"Edit workspace\")",
        ],
        target: "dialog_panel",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Dialog / AlertDialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-popovers",
        modes: &[SweepMode::Light, SweepMode::Dark, SweepMode::Rtl],
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Inspect status\") -> Tab", "keyboard-tab-1"],
        target: "hover_card_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App HoverCard popup_enter animates opacity 0.0 -> 1.0 when opened via keyboard Tab focus",
    },
    LegacyDefectTicket {
        story_id: "app.compound-popovers",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Inspect status\")", "Button(\"Open popover\")"],
        target: "popover_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Popover popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-wave-e1",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Command Palette\")"],
        target: "command_dialog_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App CommandDialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-wave-e2",
        modes: &[SweepMode::Rtl, SweepMode::TextScale2x],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-2"],
        target: "domain_clear + input_group",
        expected_count: Some(2),
        owner: "Plan 92",
        reason: "InputGroup paints 3dp focus_visible_within halo simultaneously with focused inner domain_clear button ring",
    },
    LegacyDefectTicket {
        story_id: "app.controls",
        modes: &[
            SweepMode::Light,
            SweepMode::Dark,
            SweepMode::HighContrast,
            SweepMode::TextScale2x,
        ],
        kind: TicketKind::LowTextContrast,
        triggers: &["initial-mount"],
        target: "\"★\"",
        expected_count: None,
        owner: "Plan 92",
        reason: "RatingItemSkin sets selected star glyph color to $AppTokens.accent.selection_mark (white on light/HC card: 1.17:1-1.55:1 contrast)",
    },
    LegacyDefectTicket {
        story_id: "app.controls",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Workspace\")"],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.craft",
        modes: &[SweepMode::Light],
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Actions\") -> MenuItem(\"Export\")"],
        target: "Export",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Toast triggered by Actions -> Export animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.craft",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Drawer\") -> Tab"],
        target: "hover_card_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App HoverCard opened via Drawer -> Tab animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.craft",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Actions\")"],
        target: "menu_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Menu popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.craft",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Draft details\")"],
        target: "popover_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Popover popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.overlays",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Open confirmation\")"],
        target: "dialog_panel",
        expected_count: None,
        owner: "Plan 92",
        reason: "App ConfirmDialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.pin-input",
        modes: NON_HC_MODES,
        kind: TicketKind::DualFocus,
        triggers: &[
            "TextInput(\"New code\")",
            "TextInput(\"Verification code\")",
            "keyboard-tab-1",
        ],
        target: "Box + Box",
        expected_count: Some(2),
        owner: "Plan 92",
        reason: "PinSlotSkin paints 3dp gray focus halo on `when .active` without gating on focus_within, leaving two PinInputs with simultaneous focus halos across all 4 non-HC modes",
    },
    LegacyDefectTicket {
        story_id: "app.tag-input",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Project tags\")"],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App TagInput Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Find a project\")", "ComboBox(\"Project\")"],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Virtual Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Open project commands\")"],
        target: "command_palette_panel",
        expected_count: None,
        owner: "Plan 92",
        reason: "App CommandPalette modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Workspace\")"],
        target: "select_options",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Select popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.workspace",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Preview quality\")"],
        target: "<unnamed-overlay>",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.workspace",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Clear notes\")", "Button(\"Export project…\")"],
        target: "dialog_panel",
        expected_count: None,
        owner: "Plan 92",
        reason: "App ConfirmDialog / Export Dialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.workspace",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["ComboBox(\"Quality\")"],
        target: "select_options",
        expected_count: None,
        owner: "Plan 92",
        reason: "App Select popup_enter animates opacity 0.0 -> 1.0",
    },
    // =========================================================================
    // Game HUD Overlay Motion & 2x Scale Reflow (Plan 92 / Game HUD follow-up)
    // =========================================================================
    LegacyDefectTicket {
        story_id: "game.compound-g2",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Pause mission\")"],
        target: "pause-panel",
        expected_count: None,
        owner: "Plan 92",
        reason: "Game PauseMenuShell animates panel opacity 0.0 -> 1.0 during modal enter",
    },
    LegacyDefectTicket {
        story_id: "game.hud-kit-suite",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Pause pane\")"],
        target: "Player 2 paused",
        expected_count: None,
        owner: "Plan 92",
        reason: "Game PauseMenuShell animates panel opacity 0.0 -> 1.0 during modal enter",
    },
    LegacyDefectTicket {
        story_id: "game.hud-kit-suite",
        modes: &[SweepMode::TextScale2x],
        kind: TicketKind::SiblingOverlap,
        triggers: &["initial-mount"],
        target: "Button:\"Y, LT, Heal\" <-> Button:\"Zoom in\"",
        expected_count: None,
        owner: "Plan 92",
        reason: "At 2x text scale, gamepad action button 'Y, LT, Heal' collides directly with minimap 'Zoom in' button (44.0x42.3px)",
    },
    LegacyDefectTicket {
        story_id: "game.pause-menu",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Pause\")"],
        target: "game-pause",
        expected_count: None,
        owner: "Plan 92",
        reason: "Game PauseMenuShell animates panel opacity 0.0 -> 1.0 during modal enter",
    },
    LegacyDefectTicket {
        story_id: "game.transition-curtain",
        modes: NON_HC_MODES,
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Load next scene\")"],
        target: "game-curtain",
        expected_count: None,
        owner: "Plan 92",
        reason: "Game TransitionCurtain intentionally fades fullscreen curtain opacity 0.0 -> 1.0",
    },
];

#[derive(Debug, Default)]
struct RatchetOutcome {
    unexpected: Vec<ObservedDefect>,
    ambiguous: Vec<(ObservedDefect, Vec<usize>)>,
    stale_modes: Vec<(usize, SweepMode)>,
    stale_triggers: Vec<(usize, &'static str)>,
}

impl RatchetOutcome {
    fn is_clean(&self) -> bool {
        self.unexpected.is_empty()
            && self.ambiguous.is_empty()
            && self.stale_modes.is_empty()
            && self.stale_triggers.is_empty()
    }
}

fn ticket_matches(ticket: &LegacyDefectTicket, defect: &ObservedDefect) -> bool {
    ticket.story_id == defect.story_id
        && ticket.modes.contains(&defect.mode)
        && ticket.kind == defect.kind
        && ticket.triggers.contains(&defect.trigger.as_str())
        && ticket.target == defect.target
        && ticket.expected_count == defect.count
}

fn reconcile_tickets(
    tickets: &[LegacyDefectTicket],
    scoped_stories: &BTreeSet<&str>,
    include_appearance_snap: bool,
    observed: &[ObservedDefect],
) -> RatchetOutcome {
    let mut outcome = RatchetOutcome::default();
    let mut matched_modes: BTreeSet<(usize, SweepMode)> = BTreeSet::new();
    let mut matched_triggers: BTreeSet<(usize, String)> = BTreeSet::new();

    for defect in observed {
        let matches: Vec<usize> = tickets
            .iter()
            .enumerate()
            .filter_map(|(idx, ticket)| ticket_matches(ticket, defect).then_some(idx))
            .collect();
        match matches.as_slice() {
            [] => outcome.unexpected.push(defect.clone()),
            [single] => {
                matched_modes.insert((*single, defect.mode));
                matched_triggers.insert((*single, defect.trigger.clone()));
            }
            _ => outcome.ambiguous.push((defect.clone(), matches)),
        }
    }

    for (idx, ticket) in tickets.iter().enumerate() {
        let in_scope = scoped_stories.contains(ticket.story_id)
            && ((ticket.kind == TicketKind::AppearanceSnap) == include_appearance_snap);
        if !in_scope {
            continue;
        }
        for &mode in ticket.modes {
            if !matched_modes.contains(&(idx, mode)) {
                outcome.stale_modes.push((idx, mode));
            }
        }
        for &trigger in ticket.triggers {
            if !matched_triggers.contains(&(idx, trigger.to_owned())) {
                outcome.stale_triggers.push((idx, trigger));
            }
        }
    }

    outcome
}

fn continuous_exemption_for(story_id: &str) -> Option<&'static ContinuousWakeExemption> {
    CONTINUOUS_WAKE_EXEMPTIONS
        .iter()
        .find(|entry| entry.story_id == story_id)
}

fn compile_themed_story(story: &Story<'_>) -> Arc<CompiledModule> {
    let rel = story
        .uri
        .as_str()
        .strip_prefix("@fret_ui/stories/src/")
        .unwrap_or_else(|| panic!("unexpected story URI: {}", story.uri));
    let wrapper = format!(
        r#"@fret(1)
import "./{rel}" as target
import {{ light as app_light, dark as app_dark, high_contrast as app_hc }} from "@fret_ui/app/themes"
import {{ studio_light, studio_dark, studio_high_contrast }} from "@fret_ui/studio/themes"
import {{ GameTokens, hud_high_contrast }} from "@fret_ui/game/themes"

theme hud_default for GameTokens {{}}

extern readonly ux_sweep_theme: String = "ux_sweep.theme"

export component Story() {{
    col(key: "ux_sweep_root", w: 100%, h: 100%)
        @theme(
            apply: [
                match ux_sweep_theme {{
                    "dark" => app_dark,
                    "high_contrast" => app_hc,
                    _ => app_light,
                }},
                match ux_sweep_theme {{
                    "dark" => studio_dark,
                    "high_contrast" => studio_high_contrast,
                    _ => studio_light,
                }},
                match ux_sweep_theme {{
                    "high_contrast" => hud_high_contrast,
                    _ => hud_default,
                }},
            ],
        ) {{
        target::Story()
    }}
}}
"#
    );

    let provider = BuiltinAssetProvider::new();
    let index_uri = provider
        .package_roots()
        .resolve("@fret_ui/stories/src/index.fret")
        .expect("stories index URI");
    let wrapper_bytes = wrapper.into_bytes();
    let project = package_fixtures::packages()
        .compile_entry(&index_uri, |uri| {
            (*uri == index_uri).then(|| wrapper_bytes.clone())
        })
        .unwrap_or_else(|err| panic!("compiling wrapper for {}: {err:?}", story.header.id))
        .unwrap_or_else(|| panic!("missing index entry for {}", story.header.id));
    let blueprint = package_fixtures::blueprint(&project);
    blueprint
        .compile(package_fixtures::standard_tags())
        .unwrap_or_else(|err| panic!("linking wrapper for {}: {err:?}", story.header.id))
}

fn mount_story_mode(module: Arc<CompiledModule>, story: &Story<'_>, mode: SweepMode) -> FretTester {
    let mut store = DataStore::new();
    if let Some(fixture) = story.header.fixture {
        fixture.seed(&mut store);
    }
    let theme_path = store.path("ux_sweep.theme");
    let _ = store.set(theme_path, UiValue::from(mode.theme_token()));
    craft_harness::set_fixture_locale(&mut store, mode.direction());

    let size = story.header.viewport.map(|d| d as f32);
    let environment = craft_harness::surface_environment(size)
        .with_font_scale(mode.font_scale())
        .with(|env| {
            env.high_contrast = mode.high_contrast();
            env.reduced_motion = Some(false);
        });
    let input_roles = if matches!(
        story.header.id.as_str(),
        "game.hud-kit-suite" | "game.compound-g2"
    ) {
        vec![("player_two".into(), SeatId(1))]
    } else {
        Vec::new()
    };

    let mut ui = FretTester::mount_compiled(
        module,
        STORY_ENTRY,
        size.into(),
        store,
        MountOptions {
            environment: EnvironmentScope::Initial(environment),
            input_roles,
            ..MountOptions::default()
        },
    )
    .unwrap_or_else(|err| panic!("{} ({}): {err}", story.header.id, mode.name()));

    ui.set_environment(environment);
    ui.tree.set_reduced_motion(false);
    craft_harness::pin_fonts(&mut ui, craft_harness::APP_FONTS);
    ui.set_screen_overlay(true);

    if let Some(rows) = story
        .header
        .fixture
        .and_then(|fixture| fixture.outliner_rows_by_key())
        && let Some(outline) = ui.tree.find_by_key(ui.root(), "outline")
        && let Some(control) = ui.base.control(outline)
    {
        ui.with_mount(|tree, store, controls, _| {
            let _ = controls.set_tree_view_rows_by_key(tree, store, control, rows);
        })
        .unwrap();
    }

    ui.pump(Duration::ZERO).unwrap();
    if continuous_exemption_for(&story.header.id).is_some() {
        ui.pump(Duration::from_millis(16)).unwrap();
    } else {
        let _ = ui.settle(Duration::from_secs_f64(1.0 / 60.0), 30);
    }
    ui
}

fn apply_story_output(ui: &mut FretTester, story: &Story<'_>, output: Output) {
    let fixture = story.header.fixture;
    for action in output.actions {
        match action {
            UiAction::Trigger {
                action: action_id,
                payload,
                ..
            } => {
                if let Some(fixture) = fixture {
                    let page = ui
                        .tree
                        .find_by_key(ui.root(), "workspace_page")
                        .or_else(|| ui.tree.find_by_key(ui.root(), "ux_sweep_root"));
                    let _ = ui.with_mount(|_, store, _, mount| {
                        fixture.apply_action_at(store, action_id, payload.as_ref(), |_, name| {
                            page.and_then(|scope| mount.state_path(Some(scope), name))
                                .or_else(|| mount.state_path(None, name))
                        });
                    });
                }
            }
            UiAction::SetPath {
                path,
                phase: fret_core::EditPhase::Commit,
                mode: fret_core::EditMode::Absolute(ref value),
                ..
            } => {
                let proposal = value.clone();
                match ui.store.try_set(path, proposal.clone()) {
                    Ok(_changed) => {
                        let canonical = ui.store.get(path).cloned().unwrap_or(proposal);
                        let revision = ui.store.revision(path).unwrap_or_default();
                        let _ = ui.acknowledge_base_write(
                            &action,
                            WriteOutcome::Accepted {
                                canonical,
                                revision,
                            },
                        );
                    }
                    Err(err) => {
                        let _ = ui.acknowledge_base_write(
                            &action,
                            WriteOutcome::Rejected(WriteRejection {
                                code: "projection_rejected".into(),
                                message: err.to_string().into(),
                            }),
                        );
                    }
                }
            }
            _ => {}
        }
    }
}

fn canonical_node_tag(key: Option<&str>, label: Option<&str>, role: SemanticsRole) -> String {
    if let Some(key) = key.filter(|k| !k.is_empty()) {
        key.to_owned()
    } else if let Some(label) = label.filter(|l| !l.is_empty()) {
        format!("{role:?}:{label:?}")
    } else {
        format!("{role:?}")
    }
}

fn classify_defect(
    story_id: &str,
    mode: SweepMode,
    defect: &SweepDefect,
) -> Result<ObservedDefect, String> {
    let trigger = defect.trigger_identity().to_owned();
    match defect.kind() {
        SweepDefectKind::ControllerPanic { message } => Err(format!(
            "{story_id} [{}] UNWAIVABLE controller_panic @ {trigger}: {message}",
            mode.name()
        )),
        SweepDefectKind::PumpError { message } => Err(format!(
            "{story_id} [{}] UNWAIVABLE pump_error @ {trigger}: {message}",
            mode.name()
        )),
        SweepDefectKind::SettleFailure { message } => Err(format!(
            "{story_id} [{}] UNWAIVABLE settle_failure @ {trigger}: {message}",
            mode.name()
        )),
        SweepDefectKind::EvaluationFault { counts } => Ok(ObservedDefect {
            story_id: story_id.to_owned(),
            mode,
            kind: TicketKind::EvaluationFault,
            trigger,
            target: format!("{counts:?}"),
            count: None,
            detail: format!("{counts:?}"),
        }),
        SweepDefectKind::DualFocus { report } => {
            let mut hit_tags: Vec<String> = report
                .ring_hits()
                .iter()
                .map(|hit| canonical_node_tag(hit.key(), hit.label(), hit.role()))
                .collect();
            hit_tags.sort();
            let target = if hit_tags.is_empty() {
                format!("focused_nodes:{}", report.focused_nodes().len())
            } else {
                hit_tags.join(" + ")
            };
            let detail = report
                .ring_hits()
                .iter()
                .map(|hit| {
                    format!(
                        "{:?}(key={:?},label={:?},kind={:?})",
                        hit.role(),
                        hit.key(),
                        hit.label(),
                        hit.kind()
                    )
                })
                .collect::<Vec<_>>()
                .join(" | ");
            Ok(ObservedDefect {
                story_id: story_id.to_owned(),
                mode,
                kind: TicketKind::DualFocus,
                trigger,
                target,
                count: Some(report.ring_hits().len()),
                detail,
            })
        }
        SweepDefectKind::TranslucentOverlayEnter {
            key,
            label,
            min_opacity,
            samples,
            ..
        } => {
            let target = key
                .as_deref()
                .filter(|k| !k.is_empty())
                .or_else(|| label.as_deref().filter(|l| !l.is_empty()))
                .unwrap_or("<unnamed-overlay>")
                .to_owned();
            let trace: Vec<String> = samples
                .iter()
                .map(|s| {
                    if s.is_settled() {
                        format!("settled:{:.3}", s.effective_opacity())
                    } else {
                        format!("{}ms:{:.3}", s.elapsed_ms(), s.effective_opacity())
                    }
                })
                .collect();
            Ok(ObservedDefect {
                story_id: story_id.to_owned(),
                mode,
                kind: TicketKind::TranslucentOverlayEnter,
                trigger,
                target,
                count: None,
                detail: format!("min_opacity={min_opacity:.3} [{}]", trace.join(", ")),
            })
        }
        SweepDefectKind::OverlayLifecycleViolation {
            key,
            label,
            phase,
            reason,
            ..
        } => {
            let base = key
                .as_deref()
                .filter(|k| !k.is_empty())
                .or_else(|| label.as_deref().filter(|l| !l.is_empty()))
                .unwrap_or("<unnamed-overlay>");
            Ok(ObservedDefect {
                story_id: story_id.to_owned(),
                mode,
                kind: TicketKind::OverlayLifecycle,
                trigger,
                target: format!("{base}@{phase}"),
                count: None,
                detail: reason.clone(),
            })
        }
        SweepDefectKind::SiblingControlOverlap {
            first_key,
            first_label,
            first_role,
            second_key,
            second_label,
            second_role,
            overlap,
            ..
        } => {
            let mut pair = [
                canonical_node_tag(first_key.as_deref(), first_label.as_deref(), *first_role),
                canonical_node_tag(second_key.as_deref(), second_label.as_deref(), *second_role),
            ];
            pair.sort();
            Ok(ObservedDefect {
                story_id: story_id.to_owned(),
                mode,
                kind: TicketKind::SiblingOverlap,
                trigger,
                target: format!("{} <-> {}", pair[0], pair[1]),
                count: None,
                detail: format!("{:.1}x{:.1}px", overlap.width, overlap.height),
            })
        }
        SweepDefectKind::LowTextContrast { violation } => {
            let target = match violation.key() {
                Some(key) if !key.is_empty() => format!("{key}:{:?}", violation.text()),
                _ => format!("{:?}", violation.text()),
            };
            Ok(ObservedDefect {
                story_id: story_id.to_owned(),
                mode,
                kind: TicketKind::LowTextContrast,
                trigger,
                target,
                count: None,
                detail: format!(
                    "ratio={:?} min={:.2}",
                    violation.ratio(),
                    violation.min_ratio()
                ),
            })
        }
        SweepDefectKind::SpuriousScroll { violation } => Ok(ObservedDefect {
            story_id: story_id.to_owned(),
            mode,
            kind: TicketKind::SpuriousScroll,
            trigger,
            target: violation.target_identity(),
            count: None,
            detail: format!(
                "extent={:.2}/{:.2} limit={:?} offset={:?} visual={:?}",
                violation.resolved_extent(),
                violation.max_extent(),
                violation.scroll_limit(),
                violation.scroll_offset(),
                violation.visual_scroll_offset(),
            ),
        }),
        SweepDefectKind::FlushClip { violation } => Ok(ObservedDefect {
            story_id: story_id.to_owned(),
            mode,
            kind: TicketKind::FlushClip,
            trigger,
            target: violation.target_identity(),
            count: None,
            detail: format!(
                "clipped={:.2}px clip={:?} child={:?}",
                violation.clipped_physical_px(),
                violation.clip_bounds(),
                violation.child_bounds(),
            ),
        }),
        SweepDefectKind::UnparkedWake {
            wake,
            reasons,
            wake_reasons,
        } => {
            let mut sorted: Vec<String> = wake_reasons.iter().map(|r| format!("{r:?}")).collect();
            sorted.sort();
            Ok(ObservedDefect {
                story_id: story_id.to_owned(),
                mode,
                kind: TicketKind::UnparkedWake,
                trigger,
                target: sorted.join("+"),
                count: Some(wake_reasons.len()),
                detail: format!("wake={wake:?} sources={reasons:?}"),
            })
        }
        other => Err(format!(
            "{story_id} [{}] UNWAIVABLE unknown defect @ {trigger}: {other:?}",
            mode.name()
        )),
    }
}

fn run_bucket_shard(bucket: StoryBucket, shard: usize, shards: usize) {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();
    let stories: Vec<_> = catalog
        .iter()
        .filter(|story| bucket.contains(&story.header.id))
        .skip(shard)
        .step_by(shards)
        .collect();
    assert!(
        !stories.is_empty(),
        "expected stories for {bucket:?} shard {shard}/{shards}"
    );
    let shard_ids: BTreeSet<&str> = stories.iter().map(|s| s.header.id.as_str()).collect();

    let mut unwaivable_failures = Vec::new();
    let mut coverage_failures = Vec::new();
    let mut matched_zero_coverage = BTreeSet::<usize>::new();
    let mut observed_defects: BTreeMap<ObservedDefectKey, ObservedDefect> = BTreeMap::new();
    let mut observed_continuous_stories = BTreeSet::<String>::new();

    for story in stories {
        let module = compile_themed_story(story);
        let continuous = continuous_exemption_for(&story.header.id);

        for &mode in SweepMode::ALL {
            let mut ui = mount_story_mode(Arc::clone(&module), story, mode);
            let mut config = StorySweepConfig::default();
            config.seed = 0x5EED_9401 ^ (mode as u64);
            config.max_steps = 20;
            config.high_contrast = mode.high_contrast();
            config.check_parked_wake = true;
            config.allowed_continuous_wakes = continuous
                .map(|c| c.allowed_reasons.to_vec())
                .unwrap_or_default();

            let report = InteractiveStorySweep::new(config)
                .sweep_with_hook(&mut ui, |ui, output| apply_story_output(ui, story, output));

            if let Some(exemption) = continuous
                && report
                    .observed_wake_reasons()
                    .iter()
                    .any(|r| exemption.allowed_reasons.contains(r))
            {
                observed_continuous_stories.insert(story.header.id.clone());
            }

            let is_display_only = DISPLAY_ONLY_STORIES.contains(&story.header.id.as_str());
            if is_display_only {
                if report.inventory().discovered_total() > 0 {
                    coverage_failures.push(format!(
                        "{} [{}]: listed in DISPLAY_ONLY_STORIES but discovered {} interactive controls",
                        story.header.id,
                        mode.name(),
                        report.inventory().discovered_total()
                    ));
                }
            } else if report.inventory().succeeded_count() == 0 {
                if let Some(zc_idx) = KNOWN_ZERO_COVERAGE_DEFECTS
                    .iter()
                    .position(|t| t.story_id == story.header.id && t.mode == mode)
                {
                    matched_zero_coverage.insert(zc_idx);
                } else {
                    coverage_failures.push(format!(
                        "{} [{}]: exercised 0 interactive controls (discovered={}, unreachable={})",
                        story.header.id,
                        mode.name(),
                        report.inventory().discovered_total(),
                        report.inventory().unreachable().len()
                    ));
                }
            }

            for defect in report.defects() {
                match classify_defect(&story.header.id, mode, defect) {
                    Ok(obs) => {
                        let key = ObservedDefectKey {
                            story_id: obs.story_id.clone(),
                            mode: obs.mode,
                            kind: obs.kind,
                            trigger: obs.trigger.clone(),
                            target: obs.target.clone(),
                            count: obs.count,
                        };
                        observed_defects.entry(key).or_insert(obs);
                    }
                    Err(fatal) => unwaivable_failures.push(fatal),
                }
            }
        }
    }

    let observed_list: Vec<ObservedDefect> = observed_defects.into_values().collect();
    let outcome = reconcile_tickets(KNOWN_LEGACY_DEFECTS, &shard_ids, false, &observed_list);

    let mut stale_zero_coverage = Vec::new();
    for (idx, ticket) in KNOWN_ZERO_COVERAGE_DEFECTS.iter().enumerate() {
        if shard_ids.contains(ticket.story_id) && !matched_zero_coverage.contains(&idx) {
            stale_zero_coverage.push(format!(
                "  - [{}] {} ({}) — controls are now reachable; remove from KNOWN_ZERO_COVERAGE_DEFECTS ({})",
                ticket.owner,
                ticket.story_id,
                ticket.mode.name(),
                ticket.reason
            ));
        }
    }

    let mut stale_continuous = Vec::new();
    for exemption in CONTINUOUS_WAKE_EXEMPTIONS {
        if shard_ids.contains(exemption.story_id)
            && !observed_continuous_stories.contains(exemption.story_id)
        {
            stale_continuous.push(format!(
                "  - {} (allowed {:?}): never stayed unparked — remove from CONTINUOUS_WAKE_EXEMPTIONS ({})",
                exemption.story_id, exemption.allowed_reasons, exemption.reason
            ));
        }
    }

    assert!(
        unwaivable_failures.is_empty(),
        "Universal UX Sweep ({bucket:?} {shard}/{shards}) hit un-waivable runtime failures:\n{}",
        unwaivable_failures.join("\n")
    );
    assert!(
        coverage_failures.is_empty(),
        "Universal UX Sweep ({bucket:?} {shard}/{shards}) failed interactive coverage gate:\n{}",
        coverage_failures.join("\n")
    );
    assert!(
        outcome.ambiguous.is_empty(),
        "RATCHET INTEGRITY ({bucket:?} {shard}/{shards}): ambiguous/duplicate ticket matches:\n{}",
        outcome
            .ambiguous
            .iter()
            .map(|(obs, ids)| format!(
                "  - {} [{}] {:?} trigger={:?} target={:?} matched tickets {:?}",
                obs.story_id,
                obs.mode.name(),
                obs.kind,
                obs.trigger,
                obs.target,
                ids
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        outcome.unexpected.is_empty(),
        "Universal UX Sweep ({bucket:?} {shard}/{shards}) discovered {} unexpected defect(s):\n{}",
        outcome.unexpected.len(),
        outcome
            .unexpected
            .iter()
            .map(|obs| format!(
                "  - {} [{}] {:?} trigger={:?} target={:?} count={:?}: {}",
                obs.story_id,
                obs.mode.name(),
                obs.kind,
                obs.trigger,
                obs.target,
                obs.count,
                obs.detail
            ))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        outcome.stale_modes.is_empty() && outcome.stale_triggers.is_empty(),
        "RATCHET FAILURE ({bucket:?} {shard}/{shards}): stale legacy ticket mode(s) or trigger(s):\n{}\n{}",
        outcome
            .stale_modes
            .iter()
            .map(|&(idx, mode)| {
                let t = &KNOWN_LEGACY_DEFECTS[idx];
                format!(
                    "  - [stale mode] ticket#{idx} [{}] {} ({}) {:?} target={:?}",
                    t.owner,
                    t.story_id,
                    mode.name(),
                    t.kind,
                    t.target
                )
            })
            .collect::<Vec<_>>()
            .join("\n"),
        outcome
            .stale_triggers
            .iter()
            .map(|&(idx, trigger)| {
                let t = &KNOWN_LEGACY_DEFECTS[idx];
                format!(
                    "  - [stale trigger] ticket#{idx} [{}] {} {:?} trigger={:?} target={:?}",
                    t.owner, t.story_id, t.kind, trigger, t.target
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        stale_zero_coverage.is_empty(),
        "RATCHET FAILURE ({bucket:?} {shard}/{shards}): stale zero-coverage ticket(s):\n{}",
        stale_zero_coverage.join("\n")
    );
    assert!(
        stale_continuous.is_empty(),
        "RATCHET FAILURE ({bucket:?} {shard}/{shards}): stale continuous-wake exemption(s):\n{}",
        stale_continuous.join("\n")
    );
}

#[test]
fn universal_ux_sweep_app_stories_0() {
    run_bucket_shard(StoryBucket::App, 0, 3);
}

#[test]
fn universal_ux_sweep_app_stories_1() {
    run_bucket_shard(StoryBucket::App, 1, 3);
}

#[test]
fn universal_ux_sweep_app_stories_2() {
    run_bucket_shard(StoryBucket::App, 2, 3);
}

#[test]
fn universal_ux_sweep_studio_stories_0() {
    run_bucket_shard(StoryBucket::Studio, 0, 3);
}

#[test]
fn universal_ux_sweep_studio_stories_1() {
    run_bucket_shard(StoryBucket::Studio, 1, 3);
}

#[test]
fn universal_ux_sweep_studio_stories_2() {
    run_bucket_shard(StoryBucket::Studio, 2, 3);
}

#[test]
fn universal_ux_sweep_game_and_hud_stories() {
    run_bucket_shard(StoryBucket::GameAndHud, 0, 1);
}

#[test]
fn universal_ux_sweep_ticket_catalog_integrity_and_ratchet_negative_tests() {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();
    for (idx, ticket) in KNOWN_LEGACY_DEFECTS.iter().enumerate() {
        assert!(
            catalog.get(ticket.story_id).is_some(),
            "ticket#{idx} references unknown story_id {:?}",
            ticket.story_id
        );
        assert!(
            !ticket.modes.is_empty(),
            "ticket#{idx} ({}) must declare explicit non-empty modes",
            ticket.story_id
        );
        let unique_modes: BTreeSet<SweepMode> = ticket.modes.iter().copied().collect();
        assert_eq!(
            unique_modes.len(),
            ticket.modes.len(),
            "ticket#{idx} ({}) contains duplicate modes",
            ticket.story_id
        );
        assert!(
            !ticket.triggers.is_empty(),
            "ticket#{idx} ({}) must declare explicit non-empty triggers",
            ticket.story_id
        );
        assert!(
            !ticket.target.is_empty(),
            "ticket#{idx} ({}) must declare a non-empty exact target",
            ticket.story_id
        );
    }

    // --- Anti-Goodhart Ratchet Negative Regression Tests ---
    let scope: BTreeSet<&str> = ["demo.story"].into_iter().collect();

    // 1. Partial-mode fix: ticket covers [Light, Dark], only Light reproduces -> MUST fail ratchet!
    let partial_tickets = [LegacyDefectTicket {
        story_id: "demo.story",
        modes: &[SweepMode::Light, SweepMode::Dark],
        kind: TicketKind::TranslucentOverlayEnter,
        triggers: &["Button(\"Open\")"],
        target: "popover_content",
        expected_count: None,
        owner: "Plan 92",
        reason: "test partial mode ratchet",
    }];
    let only_light = [ObservedDefect {
        story_id: "demo.story".into(),
        mode: SweepMode::Light,
        kind: TicketKind::TranslucentOverlayEnter,
        trigger: "Button(\"Open\")".into(),
        target: "popover_content".into(),
        count: None,
        detail: "min=0.2".into(),
    }];
    let partial_res = reconcile_tickets(&partial_tickets, &scope, false, &only_light);
    assert!(
        !partial_res.is_clean() && partial_res.stale_modes == vec![(0, SweepMode::Dark)],
        "fixing 1 of 2 ticketed modes must fail ratchet, got {partial_res:?}"
    );

    // 2. Target swap: ticket expects "panel_a", "panel_b" fails -> unexpected + stale!
    let swapped = [ObservedDefect {
        story_id: "demo.story".into(),
        mode: SweepMode::Light,
        kind: TicketKind::TranslucentOverlayEnter,
        trigger: "Button(\"Open\")".into(),
        target: "other_panel".into(),
        count: None,
        detail: "min=0.2".into(),
    }];
    let swap_res = reconcile_tickets(&partial_tickets, &scope, false, &swapped);
    assert!(
        !swap_res.unexpected.is_empty() && !swap_res.stale_modes.is_empty(),
        "target swap must be rejected, got {swap_res:?}"
    );

    // 3. Added third focus ring: ticket expects count=Some(2), 3 rings fire -> MUST fail!
    let ring_tickets = [LegacyDefectTicket {
        story_id: "demo.story",
        modes: &[SweepMode::Light],
        kind: TicketKind::DualFocus,
        triggers: &["keyboard-tab-1"],
        target: "a + b",
        expected_count: Some(2),
        owner: "Plan 94-Part-2",
        reason: "test ring count ratchet",
    }];
    let three_rings = [ObservedDefect {
        story_id: "demo.story".into(),
        mode: SweepMode::Light,
        kind: TicketKind::DualFocus,
        trigger: "keyboard-tab-1".into(),
        target: "a + b + c".into(),
        count: Some(3),
        detail: "3 rings".into(),
    }];
    let ring_res = reconcile_tickets(&ring_tickets, &scope, false, &three_rings);
    assert!(
        !ring_res.unexpected.is_empty(),
        "adding a 3rd focus ring must fail expected_count=2 ticket, got {ring_res:?}"
    );

    // 4. Duplicate overlapping ticket coverage -> MUST be rejected as ambiguous!
    let dup_tickets = [partial_tickets[0], partial_tickets[0]];
    let dup_res = reconcile_tickets(&dup_tickets, &scope, false, &only_light);
    assert!(
        !dup_res.ambiguous.is_empty(),
        "duplicate overlapping ticket coverage must fail as ambiguous, got {dup_res:?}"
    );
}

fn collect_matched_appearance_pairs(
    live: &FretTester,
    reference: &FretTester,
) -> Vec<(NodeId, NodeId)> {
    let live_ids: Vec<NodeId> = live.tree.node_ids().collect();
    let ref_ids: Vec<NodeId> = reference.tree.node_ids().collect();
    assert_eq!(
        live_ids.len(),
        ref_ids.len(),
        "live and reference theme trees must share identical node topology"
    );

    let mut pairs = Vec::new();
    let mut surfaces = 0usize;
    let mut texts = 0usize;
    let mut borders = 0usize;
    let mut tabs_or_btns = 0usize;

    for (&live_id, &ref_id) in live_ids.iter().zip(ref_ids.iter()) {
        if live.tree.key(live_id) != reference.tree.key(ref_id)
            || !live.tree.is_painted(live_id)
            || !reference.tree.is_painted(ref_id)
        {
            continue;
        }
        let Some(style) = live.tree.style(live_id) else {
            continue;
        };
        let is_text = live
            .tree
            .text_content(live_id)
            .is_some_and(|t| !t.as_str().trim().is_empty());
        let is_surface = style.background.a >= 0.9
            && live
                .tree
                .visual_bounds(live_id)
                .is_some_and(|b| b.width >= 24.0 && b.height >= 16.0);
        let is_border = style.border_width > 0.0 && style.border_color.a >= 0.5;
        let is_tab_or_btn = live
            .tree
            .semantic_node(live_id)
            .is_some_and(|sem| matches!(sem.role, SemanticsRole::Tab | SemanticsRole::Button));

        let take = if is_text && texts < 8 {
            texts += 1;
            true
        } else if is_tab_or_btn && tabs_or_btns < 6 {
            tabs_or_btns += 1;
            true
        } else if is_border && borders < 6 {
            borders += 1;
            true
        } else if is_surface && surfaces < 8 {
            surfaces += 1;
            true
        } else {
            false
        };
        if take {
            pairs.push((live_id, ref_id));
        }
    }
    pairs
}

#[test]
fn universal_ux_sweep_atomic_appearance_snap() {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();
    let story_ids = [
        "app.workspace",
        "app.controls",
        "studio.workspace",
        "studio.inspector-scale",
    ];
    let scoped: BTreeSet<&str> = story_ids.into_iter().collect();
    let mut observed = Vec::new();

    for story_id in story_ids {
        let story = catalog
            .get(story_id)
            .unwrap_or_else(|| panic!("missing story {story_id}"));
        let module = compile_themed_story(story);
        let mut live = mount_story_mode(Arc::clone(&module), story, SweepMode::Light);
        let ref_light = mount_story_mode(Arc::clone(&module), story, SweepMode::Light);
        let ref_dark = mount_story_mode(Arc::clone(&module), story, SweepMode::Dark);
        let ref_hc = mount_story_mode(Arc::clone(&module), story, SweepMode::HighContrast);
        let theme_path = live.store.path("ux_sweep.theme");
        let size = story.header.viewport.map(|d| d as f32);

        for (transition, target_mode, reference) in [
            ("light->dark", SweepMode::Dark, &ref_dark),
            ("dark->high_contrast", SweepMode::HighContrast, &ref_hc),
            ("high_contrast->light", SweepMode::Light, &ref_light),
        ] {
            let pairs = collect_matched_appearance_pairs(&live, reference);
            assert!(
                !pairs.is_empty(),
                "{story_id} ({transition}): no matched painted target nodes"
            );

            let report = TemporalCraftOracle::new()
                .sample_atomic_appearance_snap_against_reference(
                    &mut live,
                    reference,
                    &pairs,
                    |ui| {
                        assert!(
                            ui.store
                                .set(theme_path, UiValue::from(target_mode.theme_token()))
                        );
                        let env = craft_harness::surface_environment(size).with(|env| {
                            env.high_contrast = target_mode.high_contrast();
                            env.reduced_motion = Some(false);
                        });
                        ui.set_environment(env);
                    },
                )
                .unwrap_or_else(|err| panic!("{story_id} ({transition}): {err}"));

            assert!(
                report.is_reference_verified(),
                "{story_id} ({transition}): expected reference verification"
            );
            assert!(
                report.changed_nodes() > 0,
                "{story_id} ({transition}): theme switch changed 0 nodes (no-op!)"
            );
            if !report.is_clean() {
                for v in report.violations() {
                    let target = v.key().or(v.label()).unwrap_or("<unnamed>").to_owned();
                    observed.push(ObservedDefect {
                        story_id: story_id.to_owned(),
                        mode: target_mode,
                        kind: TicketKind::AppearanceSnap,
                        trigger: transition.to_owned(),
                        target,
                        count: None,
                        detail: format!(
                            "delta={:.4} deco_delta={:.4}",
                            v.max_channel_delta(),
                            v.decoration_delta()
                        ),
                    });
                }
            }
        }
    }

    let outcome = reconcile_tickets(KNOWN_LEGACY_DEFECTS, &scoped, true, &observed);
    assert!(
        outcome.is_clean(),
        "Reference-backed atomic appearance-snap violations:\n  unexpected={:?}\n  ambiguous={:?}\n  stale_modes={:?}\n  stale_triggers={:?}",
        outcome.unexpected,
        outcome.ambiguous,
        outcome.stale_modes,
        outcome.stale_triggers
    );
}

#[test]
fn universal_ux_sweep_warmed_steady_state_allocations() {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();

    let mut summary_failures = Vec::new();
    for story_id in [
        "app.workspace",
        "app.controls",
        "studio.workspace",
        "studio.vector-scrub",
        "game.pause-menu",
        "game.tactical-hud",
    ] {
        let story = catalog
            .get(story_id)
            .unwrap_or_else(|| panic!("missing story {story_id}"));
        let module = compile_themed_story(story);
        let mut ui = mount_story_mode(module, story, SweepMode::Dark);
        let _ = ui.settle(Duration::from_secs_f64(1.0 / 60.0), 120);

        let paint_allocs = measure_warmed_paint_allocations(&mut ui, 8);
        if paint_allocs != 0 {
            summary_failures.push(format!("{story_id}: paint_allocs={paint_allocs}"));
        }

        let pump_allocs = measure_warmed_pump_allocations(&mut ui, 4, 8)
            .unwrap_or_else(|err| panic!("{story_id}: warmed pump failed: {err}"));
        if let Some(ticket) = KNOWN_PUMP_ALLOCATION_DEFECTS
            .iter()
            .find(|t| t.story_id == story_id)
        {
            if pump_allocs == 0 {
                summary_failures.push(format!(
                    "RATCHET FAILURE ({}): {story_id} now allocates 0 during steady pump(16ms) — remove from KNOWN_PUMP_ALLOCATION_DEFECTS",
                    ticket.owner
                ));
            } else if pump_allocs > ticket.max_expected_allocs {
                summary_failures.push(format!(
                    "{story_id}: pump_allocs={pump_allocs} regressed above ticketed ceiling {}",
                    ticket.max_expected_allocs
                ));
            }
        } else if pump_allocs != 0 {
            summary_failures.push(format!("{story_id}: pump_allocs={pump_allocs}"));
        }

        // If the story has a scrollable container, also verify warmed steady-state wheel scroll
        // executes without heap allocations (warmup separated strictly before measurement).
        let scroll_target = ui.tree.node_ids().find_map(|id| {
            let limit = ui.tree.scroll_limit(id);
            if limit[1] > 48.0 {
                let bounds = ui.tree.visual_bounds(id)?;
                Some((
                    [
                        bounds.x + bounds.width * 0.5,
                        bounds.y + bounds.height * 0.5,
                    ],
                    id,
                ))
            } else {
                None
            }
        });
        if let Some((scroll_center, _scroller)) = scroll_target {
            let scroll_allocs = measure_warmed_interaction_allocations(
                &mut ui,
                |ui| {
                    for _ in 0..3 {
                        ui.dispatch(
                            PointerPhase::Wheel([0.0, -12.0], Default::default())
                                .at(fret_core::PointerId::Mouse, scroll_center),
                        );
                        ui.pump(Duration::from_millis(16))?;
                    }
                    Ok(())
                },
                |ui| {
                    for _ in 0..4 {
                        ui.dispatch(
                            PointerPhase::Wheel([0.0, -12.0], Default::default())
                                .at(fret_core::PointerId::Mouse, scroll_center),
                        );
                        ui.pump(Duration::from_millis(16))?;
                    }
                    Ok(())
                },
            )
            .unwrap_or_else(|err| panic!("{story_id}: warmed scroll failed: {err}"));
            if scroll_allocs != 0 {
                summary_failures.push(format!("{story_id}: scroll_allocs={scroll_allocs}"));
            }
        }
    }
    assert!(
        summary_failures.is_empty(),
        "Warmed steady-state allocation violations:\n{}",
        summary_failures.join("\n")
    );
}
