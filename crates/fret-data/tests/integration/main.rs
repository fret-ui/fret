#![forbid(unsafe_code)]
mod adapter_generation;
mod environment;
mod field_index;
mod i18n;
mod material_registry;
mod named_icons;
mod plan39_liveops;
mod row_templates;
mod schema_wire;
mod scrub;
mod settle;
mod store_fallback;
mod store_patches;

#[cfg(feature = "source")]
mod bundle_envelope;
#[cfg(feature = "source")]
mod container_reload;
#[cfg(feature = "source")]
mod display_preflight;
#[cfg(feature = "source")]
mod event_bindings;
#[cfg(feature = "source")]
mod heap_gate;
#[cfg(feature = "source")]
mod host_binding;
#[cfg(feature = "source")]
mod inspection;
#[cfg(feature = "source")]
mod invalidation;
#[cfg(feature = "source")]
mod localize;
#[cfg(feature = "source")]
mod multi_shadow;
#[cfg(feature = "source")]
mod plan55_presentation;
#[cfg(feature = "source")]
mod reduced_motion;
#[cfg(feature = "source")]
mod rich_text;
#[cfg(feature = "source")]
mod row_publication;
#[cfg(feature = "source")]
mod scoped_keyed_isolation;
#[cfg(feature = "source")]
mod source_compile;
#[cfg(feature = "source")]
mod theme_selection;

#[cfg(feature = "hot-reload")]
mod action_wire;
#[cfg(feature = "hot-reload")]
mod assets;
#[cfg(feature = "hot-reload")]
mod atlas;
#[cfg(feature = "hot-reload")]
mod audit_regressions;
#[cfg(feature = "hot-reload")]
mod blueprint_bundle_api_matrix;
#[cfg(feature = "hot-reload")]
mod bundle_runtime;
#[cfg(feature = "hot-reload")]
mod instance_reload;
#[cfg(feature = "hot-reload")]
mod lexical_scope_regressions;
#[cfg(feature = "hot-reload")]
mod multi_tree_publication;
#[cfg(feature = "hot-reload")]
mod native_composition_audit;
#[cfg(feature = "hot-reload")]
mod native_consensus;
#[cfg(feature = "hot-reload")]
mod native_phase_a_gpu;
#[cfg(feature = "hot-reload")]
mod native_portal_admission;
#[cfg(feature = "hot-reload")]
mod native_virtual_audit;
#[cfg(feature = "hot-reload")]
mod patch;
#[cfg(feature = "hot-reload")]
mod property_projection_parity;
#[cfg(feature = "hot-reload")]
mod reconciliation_parity;
#[cfg(feature = "hot-reload")]
mod reload_publication;
#[cfg(feature = "hot-reload")]
mod resource_projection;
#[cfg(feature = "hot-reload")]
mod retained_structure;
#[cfg(feature = "hot-reload")]
mod row_pool;
#[cfg(feature = "hot-reload")]
mod scoped_reconciliation;
#[cfg(feature = "hot-reload")]
mod secret_and_assets_e2e;
#[cfg(feature = "hot-reload")]
mod secret_and_events_e2e;
#[cfg(feature = "hot-reload")]
mod slot_delegation;
#[cfg(feature = "hot-reload")]
mod streaming_reload;
#[cfg(feature = "hot-reload")]
mod surfaces;
mod text_settlement;
#[cfg(feature = "hot-reload")]
mod wave5c_plan22b;
#[cfg(feature = "hot-reload")]
mod wave_r1a_bundle_authority;
#[cfg(feature = "hot-reload")]
mod wave_r1a_style_geometry;
#[cfg(feature = "hot-reload")]
mod wave_r2_perf_and_reload;
