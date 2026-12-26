//! Pillar 4 — Universal Interactive Story UX Sweep (Plan 94 Part 1).
//!
//! Deterministically mounts official `@fret_ui/stories` (`app`, `studio`, `game`, `hud`,
//! `coexistence`) across Light, Dark, High Contrast, RTL, and 2x text-scale modes and exercises
//! interactive controls while enforcing:
//! - 0 evaluation faults and 0 controller panics
//! - `SingleFocusOracle` (`<= 1` keyboard focus and `<= 1` painted focus ring in Light/Dark)
//! - `TemporalCraftOracle` (mid-enter overlay opacity `>= 0.99`, atomic Frame 0 appearance snap)
//! - Zero severe sibling interactive-control rect overlap
//! - `WakeDemand::Parked` after settle (excluding explicitly documented continuous demos)
//! - Warmed steady-state paint allocation budget (`0` heap allocations) on representative stories
//!
//! Anti-Goodhart Ratchet: Any genuine legacy defect uncovered in existing stories must be
//! explicitly ticketed in `KNOWN_LEGACY_DEFECTS` (referencing Plan 92 / Plan 94-Part-2) AND
//! verified to still reproduce; once fixed, the test fails until the stale ticket is removed.

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

use fret_core::{
    NodeId, SeatId, UiAction, UiValue,
    layout::{Direction, ViewportMetrics},
};
use fret_data::{
    DataStore, SurfaceEnvironment,
    asset::AssetProvider,
    patch::{CompiledModule, EnvironmentScope, MountOptions},
};
use fret_test::{
    FretTester, InteractiveStorySweep, Output, StorySweepConfig, SweepDefect, SweepDefectKind,
    TemporalCraftOracle, measure_warmed_paint_allocations,
};
use fret_tooling::stories::{STORY_ENTRY, Story, StoryCatalog};
use fret_ui_assets::BuiltinAssetProvider;

use crate::{craft_harness, package_fixtures};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct LegacyDefectTicket {
    story_id: &'static str,
    /// Specific mode name (`"light"`, `"dark"`, `"high_contrast"`, `"rtl"`, `"text_scale_2x"`)
    /// or `"*"` when the defect reproduces across modes.
    mode: &'static str,
    kind: &'static str,
    /// Substring matched against the defect signature to scope the ticket tightly.
    target: &'static str,
    owner: &'static str,
    reason: &'static str,
}

/// Explicitly ticketed genuine legacy defects uncovered by the universal sweep.
/// Every entry is ratcheted: if a ticket stops failing, the suite fails until it is removed.
/// Full structured inventory: Plan 94 Part 1 story sweep findings report.
const KNOWN_LEGACY_DEFECTS: &[LegacyDefectTicket] = &[
    // --- Studio DCC Polish (Plan 94-Part-2) ---
    LegacyDefectTicket {
        story_id: "studio.compound-s1",
        mode: "light",
        kind: "dual_focus",
        target: "studio_scroll_area_focus",
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea mirrors viewport focus_visible onto studio_scroll_area_focus while an inner TreeOutliner button holds focus, painting two 2dp blue focus rings simultaneously",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        mode: "light",
        kind: "dual_focus",
        target: "studio_scroll_area_focus",
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea paints studio_scroll_area_focus simultaneously with focused TreeOutliner buttons (Expand or collapse / Hide Observatory)",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        mode: "dark",
        kind: "dual_focus",
        target: "studio_scroll_area_focus",
        owner: "Plan 94-Part-2",
        reason: "StudioScrollArea paints studio_scroll_area_focus simultaneously with focused TreeOutliner buttons in Dark theme",
    },
    LegacyDefectTicket {
        story_id: "studio.gallery",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "studio_command_palette_panel",
        owner: "Plan 94-Part-2",
        reason: "Studio CommandPalette command_palette_enter animates opacity 0.0 -> 1.0 (0ms:0.000, 16ms:0.211, 40ms:0.488) instead of opaque micro-slide",
    },
    LegacyDefectTicket {
        story_id: "studio.tools",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "studio_command_palette_panel",
        owner: "Plan 94-Part-2",
        reason: "Studio CommandPalette command_palette_enter animates opacity 0.0 -> 1.0 across light/dark/rtl/2x modes",
    },
    // --- App Nova (Plan 92) ---
    LegacyDefectTicket {
        story_id: "app.pin-input",
        mode: "dark",
        kind: "dual_focus",
        target: "OutlineRing { width: 3.0",
        owner: "Plan 92",
        reason: "PinSlotSkin paints 3px focus halo on `when .active` without clearing/gating on focus_within, leaving two PinInputs with simultaneous focus halos",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "command_palette_panel",
        owner: "Plan 92",
        reason: "App CommandPalette modal_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "popover_content",
        owner: "Plan 92",
        reason: "App Popover popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Release reviewer",
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.app-shell",
        mode: "text_scale_2x",
        kind: "translucent_overlay_enter",
        target: "Save changes",
        owner: "Plan 92",
        reason: "App Toast toast_enter animates opacity 0.0 -> 1.0 on Save changes feedback toast",
    },
    LegacyDefectTicket {
        story_id: "app.compound-choices",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "select_options",
        owner: "Plan 92",
        reason: "App Select popup_enter animates opacity 0.0 -> 1.0 causing background ghost-bleed",
    },
    LegacyDefectTicket {
        story_id: "app.compound-choices",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Button(\"Options\")",
        owner: "Plan 92",
        reason: "App Combobox Options popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-choices",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Export preset",
        owner: "Plan 92",
        reason: "App Combobox Export preset popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-choices",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Runtime stack",
        owner: "Plan 92",
        reason: "App Combobox Runtime stack popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-menus",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "menu_content",
        owner: "Plan 92",
        reason: "App DropdownMenu popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-overlays",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "dialog_panel",
        owner: "Plan 92",
        reason: "App Dialog / AlertDialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-popovers",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "popover_content",
        owner: "Plan 92",
        reason: "App Popover popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.compound-wave-e1",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "command_dialog_content",
        owner: "Plan 92",
        reason: "App CommandDialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.controls",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "ComboBox(\"Workspace\")",
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.craft",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "menu_content",
        owner: "Plan 92",
        reason: "App Menu popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.craft",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "popover_content",
        owner: "Plan 92",
        reason: "App Popover popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.overlays",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "dialog_panel",
        owner: "Plan 92",
        reason: "App ConfirmDialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.tag-input",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Project tags",
        owner: "Plan 92",
        reason: "App TagInput Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "command_palette_panel",
        owner: "Plan 92",
        reason: "App CommandPalette modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "select_options",
        owner: "Plan 92",
        reason: "App Select popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Find a project",
        owner: "Plan 92",
        reason: "App Virtual Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.virtual_collections",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "ComboBox(\"Project\")",
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.workspace",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "dialog_panel",
        owner: "Plan 92",
        reason: "App ConfirmDialog / Export Dialog modal_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.workspace",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "select_options",
        owner: "Plan 92",
        reason: "App Select popup_enter animates opacity 0.0 -> 1.0",
    },
    LegacyDefectTicket {
        story_id: "app.workspace",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Preview quality",
        owner: "Plan 92",
        reason: "App Combobox popup_enter animates opacity 0.0 -> 1.0",
    },
    // --- Game HUD Overlay Motion (Plan 92 / Game HUD follow-up) ---
    LegacyDefectTicket {
        story_id: "game.compound-g2",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "game-pause",
        owner: "Plan 92",
        reason: "Game PauseMenuShell animates panel opacity 0.0 -> 1.0 during modal enter",
    },
    LegacyDefectTicket {
        story_id: "game.hud-kit-suite",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "Player 2 paused",
        owner: "Plan 92",
        reason: "Game PauseMenuShell animates panel opacity 0.0 -> 1.0 during modal enter",
    },
    LegacyDefectTicket {
        story_id: "game.pause-menu",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "game-pause",
        owner: "Plan 92",
        reason: "Game PauseMenuShell animates panel opacity 0.0 -> 1.0 during modal enter",
    },
    LegacyDefectTicket {
        story_id: "game.transition-curtain",
        mode: "*",
        kind: "translucent_overlay_enter",
        target: "game-curtain",
        owner: "Plan 92",
        reason: "Game TransitionCurtain intentionally fades fullscreen curtain opacity 0.0 -> 1.0",
    },
];

/// Stories with intentionally continuous looping animations (`app.surfaces` mounts an infinite
/// `Skeleton` pulse; `app.craft` toggles an infinite `Spinner` when "Show transfer activity" is
/// enabled; `app.compound-carousel` mounts a `CarouselRoot(autoplay: 3500.0)` timer) that are
/// expected not to park on `WakeDemand::Parked`.
const INTENTIONALLY_CONTINUOUS_STORIES: &[&str] =
    &["app.surfaces", "app.craft", "app.compound-carousel"];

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
    let environment = SurfaceEnvironment::new(ViewportMetrics::new(size), 96.0, 1.0)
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

    // Pump initial frame and let initial mount settle (skip settle loop on continuous demos).
    ui.pump(Duration::ZERO).unwrap();
    if INTENTIONALLY_CONTINUOUS_STORIES.contains(&story.header.id.as_str()) {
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
                let value_clone = value.clone();
                if ui.store.set(path, value_clone.clone())
                    && let Some(revision) = ui.store.revision(path)
                {
                    let _ = ui.acknowledge_base_write(
                        &action,
                        fret_base::WriteOutcome::Accepted {
                            canonical: value_clone,
                            revision,
                        },
                    );
                }
            }
            _ => {}
        }
    }
}

fn defect_kind_tag(kind: &SweepDefectKind) -> &'static str {
    match kind {
        SweepDefectKind::EvaluationFault { .. } => "evaluation_fault",
        SweepDefectKind::ControllerPanic { .. } => "controller_panic",
        SweepDefectKind::DualFocus { .. } => "dual_focus",
        SweepDefectKind::TranslucentOverlayEnter { .. } => "translucent_overlay_enter",
        SweepDefectKind::SiblingControlOverlap { .. } => "sibling_overlap",
        SweepDefectKind::UnparkedWake { .. } => "unparked_wake",
        _ => "other",
    }
}

fn defect_signature(defect: &SweepDefect) -> String {
    match &defect.kind {
        SweepDefectKind::EvaluationFault { counts } => format!("{counts:?}"),
        SweepDefectKind::ControllerPanic { message } => message.clone(),
        SweepDefectKind::DualFocus { report } => {
            let hits: Vec<String> = report
                .ring_hits
                .iter()
                .map(|hit| {
                    format!(
                        "{:?}(key={:?},label={:?},kind={:?})",
                        hit.role, hit.key, hit.label, hit.kind
                    )
                })
                .collect();
            format!(
                "focused={} rings={}: [{}]",
                report.focused_nodes.len(),
                report.ring_hits.len(),
                hits.join(" | ")
            )
        }
        SweepDefectKind::TranslucentOverlayEnter {
            key,
            label,
            min_opacity,
            samples,
            ..
        } => {
            let trace: Vec<String> = samples
                .iter()
                .map(|s| {
                    if s.settled {
                        format!("settled:{:.3}", s.effective_opacity)
                    } else {
                        format!("{}ms:{:.3}", s.elapsed_ms, s.effective_opacity)
                    }
                })
                .collect();
            format!(
                "key={key:?} label={label:?} min_opacity={min_opacity:.3} [{}]",
                trace.join(", ")
            )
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
        } => format!(
            "{first_role:?}(key={first_key:?},label={first_label:?}) overlaps {second_role:?}(key={second_key:?},label={second_label:?}) by {:.1}x{:.1}px",
            overlap.width, overlap.height
        ),
        SweepDefectKind::UnparkedWake { wake, reasons } => {
            format!("wake={wake:?} reasons={reasons:?}")
        }
        other => format!("{other:?}"),
    }
}

fn match_legacy_ticket(
    story_id: &str,
    mode: SweepMode,
    kind: &str,
    signature: &str,
) -> Option<usize> {
    if kind == "controller_panic" {
        return None;
    }
    KNOWN_LEGACY_DEFECTS.iter().position(|ticket| {
        ticket.story_id == story_id
            && (ticket.mode == "*" || ticket.mode == mode.name())
            && ticket.kind == kind
            && (ticket.target.is_empty() || signature.contains(ticket.target))
    })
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

    let mut matched_tickets = BTreeSet::<usize>::new();
    let mut unexpected_failures: BTreeMap<(String, String, String), String> = BTreeMap::new();

    for story in stories {
        let module = compile_themed_story(story);
        let check_wake = !INTENTIONALLY_CONTINUOUS_STORIES.contains(&story.header.id.as_str());

        for &mode in SweepMode::ALL {
            let mut ui = mount_story_mode(Arc::clone(&module), story, mode);
            let mut config = StorySweepConfig::default();
            config.seed = 0x5EED_9401 ^ (mode as u64);
            config.max_steps = 20;
            config.high_contrast = mode.high_contrast();
            config.check_parked_wake = check_wake;

            let report = InteractiveStorySweep::new(config)
                .sweep_with_hook(&mut ui, |ui, output| apply_story_output(ui, story, output));

            for defect in &report.defects {
                let kind = defect_kind_tag(&defect.kind);
                let signature = defect_signature(defect);
                let match_haystack = format!("{} | {signature}", defect.step_description);
                if let Some(ticket_idx) =
                    match_legacy_ticket(&story.header.id, mode, kind, &match_haystack)
                {
                    matched_tickets.insert(ticket_idx);
                } else {
                    unexpected_failures
                        .entry((
                            story.header.id.clone(),
                            mode.name().to_owned(),
                            format!("{kind} @ {}", defect.step_description),
                        ))
                        .or_insert(signature);
                }
            }
        }
    }

    // Anti-Goodhart ratchet: every ticket assigned to stories in this shard MUST still reproduce.
    let mut stale_tickets = Vec::new();
    for (idx, ticket) in KNOWN_LEGACY_DEFECTS.iter().enumerate() {
        if shard_ids.contains(ticket.story_id)
            && ticket.kind != "appearance_snap"
            && !matched_tickets.contains(&idx)
        {
            stale_tickets.push(format!(
                "  - [{}] {} ({}) kind={} target={:?} — {}",
                ticket.owner,
                ticket.story_id,
                ticket.mode,
                ticket.kind,
                ticket.target,
                ticket.reason
            ));
        }
    }

    assert!(
        unexpected_failures.is_empty(),
        "Universal UX Sweep ({bucket:?} {shard}/{shards}) discovered {} unexpected defect(s):\n{}",
        unexpected_failures.len(),
        unexpected_failures
            .iter()
            .map(|((story, mode, step), sig)| format!("  - {story} [{mode}] {step}: {sig}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    assert!(
        stale_tickets.is_empty(),
        "RATCHET FAILURE ({bucket:?} {shard}/{shards}): allowlisted legacy defects no longer fail — remove them from KNOWN_LEGACY_DEFECTS:\n{}",
        stale_tickets.join("\n")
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
    run_bucket_shard(StoryBucket::Studio, 0, 2);
}

#[test]
fn universal_ux_sweep_studio_stories_1() {
    run_bucket_shard(StoryBucket::Studio, 1, 2);
}

#[test]
fn universal_ux_sweep_game_and_hud_stories() {
    run_bucket_shard(StoryBucket::GameAndHud, 0, 1);
}

#[test]
fn universal_ux_sweep_ticket_catalog_integrity() {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();
    for ticket in KNOWN_LEGACY_DEFECTS {
        assert!(
            catalog.get(ticket.story_id).is_some(),
            "KNOWN_LEGACY_DEFECTS references unknown story_id {:?}",
            ticket.story_id
        );
        assert_ne!(
            ticket.kind, "controller_panic",
            "controller panics may never be allowlisted"
        );
    }
}

#[test]
fn universal_ux_sweep_atomic_appearance_snap() {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();
    let mut matched_tickets = BTreeSet::<usize>::new();
    let mut unexpected = Vec::new();

    for story_id in [
        "app.workspace",
        "app.controls",
        "studio.workspace",
        "studio.inspector-scale",
    ] {
        let story = catalog
            .get(story_id)
            .unwrap_or_else(|| panic!("missing story {story_id}"));
        let module = compile_themed_story(story);
        let mut ui = mount_story_mode(module, story, SweepMode::Light);
        let theme_path = ui.store.path("ux_sweep.theme");

        // Select up to 16 painted surface/text nodes with non-transparent backgrounds or ink.
        let targets: Vec<NodeId> = ui
            .tree
            .node_ids()
            .filter(|&id| {
                ui.tree.is_painted(id)
                    && ui.tree.style(id).is_some_and(|s| s.background.a >= 0.9)
                    && ui
                        .tree
                        .visual_bounds(id)
                        .is_some_and(|b| b.width >= 24.0 && b.height >= 16.0)
            })
            .take(16)
            .collect();
        assert!(
            !targets.is_empty(),
            "{story_id}: no painted target surfaces"
        );

        for (transition, next_theme, next_hc) in [
            ("light->dark", "dark", false),
            ("dark->high_contrast", "high_contrast", true),
            ("high_contrast->light", "light", false),
        ] {
            let report = TemporalCraftOracle::new()
                .sample_atomic_appearance_snap(&mut ui, &targets, |ui| {
                    assert!(ui.store.set(theme_path, UiValue::from(next_theme)));
                    let mut env = SurfaceEnvironment::new(ui.viewport(), 96.0, 1.0);
                    env.high_contrast = next_hc;
                    env.reduced_motion = Some(false);
                    ui.set_environment(env);
                })
                .unwrap_or_else(|err| panic!("{story_id} ({transition}): {err}"));

            if !report.is_clean() {
                let sig = format!(
                    "{transition}: max_delta={:.4} violations={}",
                    report.max_channel_delta,
                    report
                        .violations
                        .iter()
                        .map(|v| format!(
                            "key={:?}/label={:?}(d={:.4})",
                            v.key, v.label, v.max_channel_delta
                        ))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                if let Some(idx) =
                    match_legacy_ticket(story_id, SweepMode::Light, "appearance_snap", &sig)
                {
                    matched_tickets.insert(idx);
                } else {
                    unexpected.push(format!("  - {story_id} [{transition}]: {sig}"));
                }
            }
        }
    }

    let mut stale = Vec::new();
    for (idx, ticket) in KNOWN_LEGACY_DEFECTS.iter().enumerate() {
        if ticket.kind == "appearance_snap" && !matched_tickets.contains(&idx) {
            stale.push(format!(
                "  - [{}] {} target={:?} — {}",
                ticket.owner, ticket.story_id, ticket.target, ticket.reason
            ));
        }
    }

    assert!(
        unexpected.is_empty(),
        "Atomic appearance-snap violations detected:\n{}",
        unexpected.join("\n")
    );
    assert!(
        stale.is_empty(),
        "RATCHET FAILURE (appearance_snap): stale tickets:\n{}",
        stale.join("\n")
    );
}

#[test]
fn universal_ux_sweep_warmed_steady_state_allocations() {
    let provider = BuiltinAssetProvider::new();
    let catalog = StoryCatalog::discover(provider.story_sources()).unwrap();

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
        let allocations = measure_warmed_paint_allocations(&mut ui, 8);
        assert_eq!(
            allocations, 0,
            "{story_id}: warmed steady-state paint allocated {allocations} times across 8 frames (budget: 0)"
        );
    }
}
