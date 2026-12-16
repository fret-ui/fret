use fret_core::{PseudoState, semantics::SemanticsRole};
use fret_data::{
    patch::CustomTagSpec,
    schema::{ControlMetadata, PartId, PartSpec, ProjectionSpec, PropSpec, PropType},
};

pub(super) const FILL_PARTS: [PartId; 4] = [
    PartId("current"),
    PartId("ghost_trail"),
    PartId("preview"),
    PartId("shield"),
];
pub(super) const SLOT: PartId = PartId("slot");
const SLOT_PARTS: &[PartSpec] = &[PartSpec::optional(SLOT.0)];
pub(super) const RESOURCE: CustomTagSpec = CustomTagSpec::new("game_resource_bar", &[])
    .with_parts(&[
        PartSpec::required(FILL_PARTS[0].0).with_max_count(1),
        PartSpec::required(FILL_PARTS[1].0).with_max_count(1),
        PartSpec::required(FILL_PARTS[2].0).with_max_count(1),
        PartSpec::required(FILL_PARTS[3].0).with_max_count(1),
    ])
    .with_control_metadata(
        &[],
        &[ProjectionSpec {
            part: None,
            role: SemanticsRole::ProgressIndicator,
            pseudo_states: PseudoState::empty(),
            state_attrs: &[],
        }],
    )
    .with_projected_contract("fret-game", 1);
pub(super) const COMPASS: CustomTagSpec = slot_tag("game_compass_tape");
pub(super) const THREATS: CustomTagSpec = slot_tag("game_threat_ring");
pub(super) const DAMAGE: CustomTagSpec = slot_tag("game_damage_numbers");
pub(super) const COMBAT_FEED: CustomTagSpec = slot_tag("game_combat_feed");
pub(super) const WORLD_MARKERS: CustomTagSpec = slot_tag("game_world_markers")
    .with_properties(&[PropSpec::new("high-contrast", PropType::Bool)])
    .with_parts(&[
        PartSpec::optional("slot"),
        PartSpec::optional("glyph"),
        PartSpec::optional("marker_label"),
    ]);

const fn slot_tag(name: &'static str) -> CustomTagSpec {
    CustomTagSpec::new(name, &[])
        .with_parts(SLOT_PARTS)
        .with_control_behavior(ControlMetadata {
            keyed_parts: &[SLOT],
            ..ControlMetadata::EMPTY
        })
        .with_projected_contract("fret-game", 1)
}

/// Register these with the host's other custom tags when compiling a HUD skin.
pub const GAME_TAGS: &[CustomTagSpec] = &[
    RESOURCE,
    COMPASS,
    THREATS,
    DAMAGE,
    COMBAT_FEED,
    WORLD_MARKERS,
];
