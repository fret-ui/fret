use super::*;

fn reflect(
    glyph: bool,
    declarations: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    if glyph {
        admit_glyph_material_wgsl(&format!("{declarations} {GLYPH_FUNCTION}"), policy)
    } else {
        admit_material_wgsl(
            &format!("{declarations} {ENTRY_POINTS}"),
            "vs_main",
            "fs_main",
            policy,
        )
    }
}

#[test]
fn tier_limits_and_optional_features_only_tighten() {
    let portable = MaterialAdmissionPolicy::portable();
    let native = MaterialAdmissionPolicy::native();
    assert_eq!(portable, MaterialAdmissionPolicy::default());
    assert_eq!(native.tighten(portable), portable);
    assert_eq!(portable.tighten(native), portable);
    assert_eq!(
        [
            native.max_extra_bind_groups(),
            native.max_bindings_per_group(),
            native.max_texture_bindings(),
            native.max_sampler_bindings(),
            native.max_storage_buffer_bindings(),
            native.max_uniform_buffer_bindings()
        ],
        [7, 16, 16, 16, 8, 12]
    );
    macro_rules! permission {
        ($get:ident,$set:ident) => {{
            assert!(!portable.$get());
            assert!(native.$get());
            let restricted = native.$set(false);
            assert!(!restricted.$get());
            assert_eq!(restricted.$set(true), restricted);
            assert_eq!(portable.$set(true), portable);
            assert_eq!(native.tighten(restricted), restricted);
            assert_eq!(restricted.tighten(native), restricted);
        }};
    }
    permission!(allow_binding_arrays, with_allow_binding_arrays);
    permission!(allow_f16, with_allow_f16);
    permission!(allow_subgroups, with_allow_subgroups);
}

#[test]
fn quad_and_glyph_tiers_limit_groups_and_directives() {
    let portable = MaterialAdmissionPolicy::portable();
    let native = MaterialAdmissionPolicy::native();
    for glyph in [false, true] {
        let reserved = if glyph { 2 } else { 1 };
        for group in 0..=8 {
            let decl = format!("@group({group}) @binding(0) var samp: sampler;");
            for (policy, max) in [
                (portable, 3),
                (native, 7),
                (native.with_max_extra_bind_groups(3), reserved + 2),
                (native.tighten(portable), 3),
            ] {
                let result = reflect(glyph, &decl, &policy);
                if (reserved..=max).contains(&group) {
                    assert_eq!(
                        result.unwrap().extra_bind_group_count(),
                        group + 1 - reserved
                    );
                } else {
                    assert!(result.is_err(), "{glyph} group {group} max {max}");
                }
            }
        }
        for decl in [
            "enable f16;",
            "enable subgroups;",
            "enable f16, subgroups;",
            "enable subgroups, f16,;",
        ] {
            assert!(matches!(
                reflect(glyph, decl, &portable),
                Err(MaterialAdmissionError::ExtensionDisallowed(_))
            ));
            reflect(glyph, decl, &native).unwrap();
        }
        for policy in [
            native.with_allow_f16(false),
            native.with_allow_subgroups(false),
        ] {
            assert!(reflect(glyph, "enable f16, subgroups;", &policy).is_err());
        }
        for invalid in [
            "enable unknown;",
            "enable f16, unknown;",
            "enable ;",
            "enable f16 subgroups;",
        ] {
            for policy in [portable, native] {
                assert!(reflect(glyph, invalid, &policy).is_err());
            }
        }
    }
}

#[test]
fn arrays_preserve_aliased_element_types_and_charge_each_resource() {
    let portable = MaterialAdmissionPolicy::portable();
    let native = MaterialAdmissionPolicy::native();
    for glyph in [false, true] {
        for decl in [
            "@group(2) @binding(0) var images: binding_array<texture_2d<f32>,16>;",
            "alias Pack = Images; alias Images = binding_array<Tex, 16u>; alias Tex = texture_2d<f32>; @group(2) @binding(0) var images: Pack;",
        ] {
            for policy in [portable, native.with_allow_binding_arrays(false)] {
                assert_eq!(
                    reflect(glyph, decl, &policy),
                    Err(MaterialAdmissionError::BindingArraysDisallowed)
                );
            }
            let reflected = reflect(glyph, decl, &native).unwrap();
            assert_eq!(reflected.texture_binding_count(), 16);
            let binding = &reflected.bindings()[0];
            assert_eq!(binding.kind(), MaterialBindingKind::TextureBindingArray);
            assert_eq!(binding.summary().array_len(), Some(16));
            assert!(matches!(
                reflect(glyph, decl, &native.with_max_texture_bindings(15)),
                Err(MaterialAdmissionError::ResourceBudgetExceeded { count: 16, .. })
            ));
        }
        let samplers =
            "alias Samp=sampler; @group(2) @binding(0) var filters: binding_array<Samp, 8>;";
        let reflected = reflect(glyph, samplers, &native).unwrap();
        assert_eq!(reflected.sampler_binding_count(), 8);
        assert_eq!(
            reflected.bindings()[0].kind(),
            MaterialBindingKind::SamplerBindingArray
        );
        let storage = "alias Image=texture_storage_2d<rgba8unorm,write>; alias Images=binding_array<Image,4>; @group(2) @binding(0) var images: Images;";
        assert_eq!(
            reflect(glyph, storage, &native),
            Err(MaterialAdmissionError::StorageTexturesDisallowed)
        );
        for ty in [
            "binding_array<sampler>",
            "binding_array<sampler,0>",
            "binding_array<sampler,N>",
            "binding_array<sampler,1,2>",
            "binding_array<vec4f,1>",
            "binding_array<texture_fake,2>",
            "binding_array<texture_2d<sampler>,2>",
            "binding_array<binding_array<sampler,2>,2>",
            "binding_array<sampler,4294967295u>",
        ] {
            let decl = format!("@group(2) @binding(0) var bad: {ty};");
            assert!(reflect(glyph, &decl, &native).is_err(), "{ty}");
        }
    }
}

#[test]
fn managed_glyphs_reject_reserved_identifiers_in_references_and_declarations() {
    for decl in [
        "fn read() { let v=textureLoad(atlas,vec2i(0),0); }",
        "fn read() { let v=textureLoad(distance_atlas,vec2i(0),0,0); }",
        "fn read() { let s=atlas_sampler; }",
        "fn read() { let data=fret_instances[0]; }",
        "fn read() { let data=fret_globals; }",
        "fn read() { let data=fret_glyph_payload[0]; }",
        "fn fs_main() {}",
        "fn vs_main() {}",
        "fn fs_distance() {}",
        "fn fret_evil() {}",
        "@group(2) @binding(0) var atlas: texture_2d<f32>;",
        "fn local(atlas_sampler: u32) {}",
    ] {
        for policy in [
            MaterialAdmissionPolicy::native(),
            MaterialAdmissionPolicy::portable(),
        ] {
            assert!(
                matches!(
                    reflect(true, decl, &policy),
                    Err(MaterialAdmissionError::ReservedGlyphIdentifier(_))
                ),
                "{decl}"
            );
            let source = format!("{decl} {GLYPH_FUNCTION}");
            assert!(
                admit_glyph_material_wesl(
                    &[ShaderModuleSource::new("app::main", &source)],
                    "app::main",
                    ShaderFeatureFlags::default(),
                    &policy
                )
                .is_err()
            );
        }
    }
    reflect(
        true,
        "/* fret_globals atlas */ fn atlas_mask() {}",
        &MaterialAdmissionPolicy::portable(),
    )
    .unwrap();
}

#[test]
fn glyph_payload_uses_the_shared_word_budget_for_wgsl_and_wesl() {
    let policy = MaterialAdmissionPolicy::portable();
    let source = "@payload(tint, 0, 16) fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f { return input.color * fret_glyph_payload_vec4(1u,).xxxx; }";
    let (code, reflection) = custom_glyph_material_wgsl_source(source, &policy).unwrap();
    assert!(code.contains("color: vec4<f32>"));
    assert!(code.contains("fn fret_glyph_payload_vec4("));
    assert!(!code.contains("@payload"));
    assert_eq!(reflection.payload_words_referenced(), 0x1f);
    assert_eq!(reflection.payload_fields()[0].name(), "tint");
    let module =
        format!("import fret::prelude::{{GlyphMaterialInput, fret_glyph_payload_vec4}}; {source}");
    let (_, linked) = admit_glyph_material_wesl(
        &[ShaderModuleSource::new("app::tint", &module)],
        "app::tint",
        ShaderFeatureFlags::default(),
        &policy,
    )
    .unwrap();
    assert_eq!(linked.payload_words_referenced(), 0x1f);
    for (index, limit) in [("1u", 16), ("4u", 64), ("input.glyph_index", 48)] {
        let bad = source.replace("1u,", index);
        assert!(matches!(
            admit_glyph_material_wgsl(&bad, &policy.with_max_payload_bytes(limit)),
            Err(MaterialAdmissionError::PayloadOutOfRange { .. })
        ));
    }
}

#[test]
fn glyph_paint_packs_payload_bytes_into_prelude_slots() {
    use crate::{DrawList, GlyphPaintRecord, MaterialPayloadError};
    let mut list = DrawList::default();
    let mut paint = GlyphPaintRecord::default();
    assert_eq!(paint.material_payload_slots(&list), Some([[0; 4]; 4]));
    let before = list.revision();
    assert_eq!(
        list.try_store_glyph_material_payload(&[0; 65]),
        Err(MaterialPayloadError::TooLarge)
    );
    assert_eq!(list.revision(), before);
    let mut bytes = [0; 21];
    bytes[16..20].copy_from_slice(&0.5f32.to_ne_bytes());
    bytes[20] = 1;
    paint.material_payload = Some(list.try_store_glyph_material_payload(&bytes).unwrap());
    assert!(list.revision() > before);
    let slots = paint.material_payload_slots(&list).unwrap();
    assert_eq!(f32::from_bits(slots[1][0]), 0.5);
    assert_eq!(bytemuck::bytes_of(&slots)[20..24], [1, 0, 0, 0]);
    assert_eq!(slots[2..], [[0; 4]; 2]);
    list.clear();
    assert!(paint.material_payload_slots(&list).is_none());
}
