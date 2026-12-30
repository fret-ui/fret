#![forbid(unsafe_code)]

#[path = "../support/common.rs"]
mod common;

mod bundle_parity_and_coercions;
mod bundle_reload;
mod carousel_embla;
mod choices_form;
mod combobox_multi;
mod compound_menus;
mod compound_overlays;
mod compound_popovers;
mod compound_studio_s1;
mod compound_wave_d;
mod compound_wave_e1;
mod controller_mount_matrix;
mod desktop_ergonomics;
mod disclosure_menu;
mod drawer_vaul;
mod external_timeline_scrubber;
mod family1_forms_ranges;
mod family2_collections;
mod family3_overlays_feedback;
mod family4;
mod family5_disclosure_choices;
mod family6_virtual_collections;
mod feedback;
mod field_validation;
mod fixture;
mod gesture_heap;
mod hud_cues;
mod ime_bidi_controls;
mod inline_combobox;
mod menu_chain_corridor;
mod menu_trigger_activation;
mod mount_interaction_limits;
mod mount_retirement;
mod mounted_heap_baseline;
mod native_value_outputs;
mod overlay_settlement;
mod pin_input;
mod pressed_state_ratchet;
mod radial_and_tree_gestures;
mod ranges;
mod route_host;
mod scrub_group;
mod selection_commands;
mod send_sync;
mod sortable;
mod streaming_reload;
mod surface_parity;
mod tree_catalog;
mod typeahead;
mod value_tabs_input;
mod vector_channel_edit;
mod virtual_axis_editing;
mod virtual_list;

#[test]
fn binary_reload_fixtures_match_their_sources() {
    use fret_data::{patch::CompiledModule, runtime::FretBundle};

    let fixtures_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    let original = include_str!("../fixtures/bundle_reload.fret").replace("\r\n", "\n");
    let structure = include_str!("../fixtures/bundle_reload_structure.fret").replace("\r\n", "\n");
    let reparent = include_str!("../fixtures/bundle_reload_reparent.fret").replace("\r\n", "\n");
    let layer = include_str!("../fixtures/bundle_reload_layer.fret").replace("\r\n", "\n");
    for (name, source, bytes) in [
        (
            "bundle_reload.fretb",
            original.clone(),
            bundle_reload::ORIGINAL,
        ),
        (
            "bundle_reload_paint.fretb",
            original.replace("opacity: 0.5", "opacity: 0.75"),
            bundle_reload::PAINT,
        ),
        (
            "bundle_reload_structure.fretb",
            structure,
            bundle_reload::STRUCTURE,
        ),
        (
            "bundle_reload_reparent.fretb",
            reparent,
            bundle_reload::REPARENT,
        ),
        (
            "bundle_reload_layer.fretb",
            layer.clone(),
            bundle_reload::LAYER,
        ),
        (
            "bundle_reload_layer_closed.fretb",
            layer
                .replace("open: open", "open: false")
                .replace("\"Open\"", "\"Updated\""),
            bundle_reload::CLOSED,
        ),
    ] {
        let image = FretBundle::compile_single_module(&source).unwrap();
        let module = CompiledModule::from_verified_bundle(image, fret_base::CONTROL_TAGS).unwrap();
        if std::env::var_os("FRET_UPDATE_FIXTURES").is_some() {
            std::fs::write(fixtures_dir.join(name), module.fretb_bytes().unwrap()).unwrap();
            continue;
        }
        assert!(module.fretb_bytes() == Some(bytes), "{name}");
    }
}
