use fret_core::{PseudoState, semantics::SemanticsRole};
use fret_data::{patch::CustomTagSpec, schema::ProjectionSpec};

pub(super) const ROOT_PROJECTION: &[ProjectionSpec] = &[ProjectionSpec {
    part: None,
    role: SemanticsRole::Group,
    pseudo_states: PseudoState::empty(),
    state_attrs: &[
        "data-graph-lod",
        "data-graph-selection",
        "data-graph-port-hover",
        "data-graph-connection",
        "data-graph-active-descendant",
        "data-graph-active-port",
    ],
}];

/// Register alongside `fret_base::CONTROL_TAGS` before compiling and attaching a mount.
pub const GRAPH_CANVAS_TAG: CustomTagSpec = CustomTagSpec::new("graph_canvas", &[])
    .with_parts(&[])
    .with_control_metadata(&[], ROOT_PROJECTION)
    .with_projected_contract("fret-graph", 1);
