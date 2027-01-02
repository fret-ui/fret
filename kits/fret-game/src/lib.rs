//! Hostless game UI mechanics and HUD telemetry controllers for Fret.
//!
//! The host supplies input, world data, and elapsed time in seconds. Controllers return
//! semantic state and paint geometry that can be used with independently authored skins.
//! Enable `graph` for skill graph navigation and canvas edge projection.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod chat;
pub mod combat;
pub mod compass;
pub mod hotbar;
pub mod hud_root;
pub mod inventory;
pub mod materials;
pub mod minimap;
pub mod mount;
pub mod narrative;
pub mod particles;
pub mod prompts;
pub mod resource_bar;
#[cfg(feature = "graph")]
pub mod skill_graph;
pub mod slot_transfer;
pub mod spatial;
pub mod stack;
pub mod strategy;
pub mod telemetry;
pub mod touch;

pub use fret_core::BackDisposition;
pub use mount::GAME_TAGS;
pub use prompts::{
    ActiveDevicePrompts, GamepadGlyphStyle, HotbarSlotBinding, PromptLegendEntry, SeatBindingMap,
    SeatPromptDevice, UnifiedBinding,
};
pub use stack::{
    ActionDispatchOutcome, ActionPrompt, ActionPropagation, ActionTrigger, CancelOutcome,
    LayerActionBinding, LayerActionPolicy,
};

/// Common game HUD controllers, projections, safe-area helpers, and mount contracts.
///
/// ```
/// use fret_game::prelude::*;
///
/// let viewport = fret_render::Rect::new(0.0, 0.0, 1920.0, 1080.0);
/// let safe = HudRoot::default()
///     .safe_rect(viewport, TvSafeArea::ActionSafe95.insets(viewport))
///     .unwrap();
/// let mut bar = ResourceBar::new(1.0, 0.25, TrailDecay::Linear { units_per_second: 1.0 });
/// bar.set_current(0.6);
/// let pool = DamageNumberPool::new(32);
/// assert!(safe.width > 0.0);
/// assert_eq!(bar.project().current, 0.6);
/// assert_eq!(pool.capacity(), 32);
/// ```
pub mod prelude {
    pub use crate::BackDisposition;
    pub use crate::chat::{
        ChatOverlay, ChatProjection, ChatScrollProjection, ChatScrollState, ChatTiming,
    };
    pub use crate::combat::{
        Aura, AuraKind, AuraProjection, AuraStrip, BossPhaseBar, BossPhaseBarProjection,
        BossPhaseNotch, CombatFeed, DamageNumberEvent, DamageNumberMotion, DamageNumberPool,
        DamageNumberProjection, FeedEntry, FeedLane, KillFeed, LootTicker, WorldInteractCandidate,
        WorldInteractPrompt, WorldInteractStage,
    };
    pub use crate::compass::{CompassEdge, CompassProjection, CompassTape, Elevation};
    pub use crate::hotbar::{CooldownFill, CooldownProjection, CooldownSlot, Hotbar};
    pub use crate::hud_root::{HudAnchor, HudRoot, SplitScreenPreset, TvSafeArea};
    pub use crate::inventory::{
        CompareTooltip, InventoryFitError, InventoryGrid, InventoryMove, InventoryPlaceError,
        InventoryPlacement, InventoryPreview, InventoryRotation,
    };
    pub use crate::materials::{
        GAME_MATERIAL_RECIPES, GameMaterialRecipe, MASKED_RETICLE, MaskedReticleParams,
        RADIAL_SWEEP, RadialSweepParams, SEGMENTED_GAUGE, SegmentedGaugeParams, UI_PARTICLES,
        UiParticlesParams,
    };
    pub use crate::minimap::{MinimapBoundary, MinimapIcon, MinimapOrientation, MinimapViewport};
    pub use crate::mount::{GAME_TAGS, GameHudMount, HudMountError};
    pub use crate::narrative::{
        DialogAdvance, DialogBox, TimingOutcome, TimingTrack, TimingWindow,
    };
    pub use crate::particles::{
        OverflowPolicy, Particle, ParticleArrival, ParticleBlend, ParticleEmitter, ParticleShape,
        ReducedMotionPolicy, UiParticlePool,
    };
    pub use crate::prompts::{
        ActiveDevicePrompts, GamepadGlyphStyle, HotbarSlotBinding, PromptLegendEntry,
        SeatBindingMap, SeatPromptDevice, UnifiedBinding,
    };
    pub use crate::resource_bar::{ResourceBar, ResourceBarProjection, TrailDecay, VitalBarFills};
    #[cfg(feature = "graph")]
    pub use crate::skill_graph::{SkillEdge, SkillGraphView, SkillNode, SkillNodeId};
    pub use crate::spatial::{
        MarkerCluster, MarkerRayDepth, OffscreenIndicator, WorldMarker, WorldMarkerPlacement,
        WorldMarkerProjection,
    };
    pub use crate::stack::{
        ActionDispatchOutcome, ActionPrompt, ActionPropagation, ActionTrigger, ActivatableStack,
        CancelOutcome, CursorLock, InputActionBar, InputMode, InputPrompt, InputRoutePolicy,
        LayerActionBinding, LayerActionPolicy, PromptDevice,
    };
    pub use crate::strategy::{
        ActionPreviewDelta, HdrCalibration, KeybindCapture, KeybindOutcome, PaperDollStage,
        StepperRow, TurnOrderTrack,
    };
    pub use crate::telemetry::{
        DynamicReticle, Hitmarker, HitmarkerKind, HitmarkerProjection, MuzzleParallax,
        ReticleProjection, ThreatProjection, ThreatRing,
    };
    pub use crate::touch::{AbilityAimPad, AimOutcome, VirtualStick};
}

fn seconds(value: f32) -> f32 {
    if value.is_finite() {
        value.max(0.0)
    } else {
        0.0
    }
}

fn unit(value: f32) -> f32 {
    if value.is_nan() {
        0.0
    } else {
        value.clamp(0.0, 1.0)
    }
}

fn unit_direction(direction: [f32; 2]) -> Option<[f32; 2]> {
    let [x, y] = direction;
    let scale = x.abs().max(y.abs());
    if !x.is_finite() || !y.is_finite() || scale == 0.0 {
        return None;
    }
    let [x, y] = [x / scale, y / scale];
    let length = x.hypot(y);
    Some([x / length, y / length])
}

fn valid_rect(rect: fret_render::Rect) -> bool {
    let fret_render::Rect {
        x,
        y,
        width,
        height,
    } = rect;
    width >= 0.0
        && height >= 0.0
        && [x, y, width, height, x + width, y + height]
            .into_iter()
            .all(f32::is_finite)
}

#[cfg(test)]
mod prelude_tests {
    use crate::prelude::*;

    #[test]
    fn prelude_exposes_core_hud_controllers_without_ambiguity() {
        let viewport = fret_render::Rect::new(0.0, 0.0, 1280.0, 720.0);
        let safe = HudRoot::default()
            .safe_rect(viewport, TvSafeArea::ActionSafe95.insets(viewport))
            .unwrap();
        assert!(safe.width < 1280.0);
        assert!(safe.height < 720.0);
        assert!(!GAME_TAGS.is_empty());
        assert!(!GAME_MATERIAL_RECIPES.is_empty());
        let bar = ResourceBar::new(
            0.75,
            0.2,
            TrailDecay::Linear {
                units_per_second: 1.0,
            },
        );
        assert_eq!(bar.project().current, 0.75);
        assert_eq!(DamageNumberPool::new(8).capacity(), 8);
        let mut hotbar = Hotbar::new(
            vec![CooldownSlot::new(
                CooldownFill::Radial,
                std::num::NonZeroU16::MIN,
                4.0,
                0.2,
            )],
            1.0,
        );
        assert!(hotbar.select(Some(0)));
        assert_eq!(hotbar.selected(), Some(0));
    }
}
