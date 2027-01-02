use super::digest::sha256;
use super::*;

mod admission;

const GLYPH_FUNCTION: &str = "fn fret_glyph_material(input: GlyphMaterialInput) -> vec4<f32> { return vec4<f32>(input.coverage); }";

#[test]
fn glyph_storage_arrays_retain_their_kind_and_explicit_permission() {
    let source = "alias Img = texture_storage_2d<rgba8unorm,write>;
            @group(2) @binding(0) var dst: binding_array<Img, 3>;
            fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {return input.color;}";
    let policy = MaterialAdmissionPolicy::native_with_resource_permissions(true, false, false);
    let reflected = admit_glyph_material_wgsl(source, &policy).unwrap();
    assert_eq!(
        reflected.bindings()[0].kind(),
        MaterialBindingKind::StorageTextureBindingArray
    );
    assert_eq!(reflected.bindings()[0].summary().array_len(), Some(3));
    assert!(admit_glyph_material_wgsl(source, &policy.with_max_texture_bindings(2)).is_err());
    for restricted in [
        policy.tighten(MaterialAdmissionPolicy::native()),
        MaterialAdmissionPolicy::native().tighten(policy),
    ] {
        assert_eq!(
            admit_glyph_material_wgsl(source, &restricted),
            Err(MaterialAdmissionError::StorageTexturesDisallowed)
        );
    }
    assert!(matches!(
        admit_glyph_material_wgsl(&format!("struct FretVertex {{ a: f32 }} {source}"), &policy),
        Err(MaterialAdmissionError::ReservedGlyphIdentifier(_))
    ));
}

#[test]
fn glyph_bindings_start_after_the_atlas_and_obey_layout_limits() {
    for group in 0..=4 {
        let binding = format!("@group({group}u) @binding(0) var tex: texture_2d<f32>;");
        let source = format!("{binding} {GLYPH_FUNCTION}");
        let module = format!("import fret::prelude::{{GlyphMaterialInput}}; {source}");
        for limit in 0..=3 {
            let policy = MaterialAdmissionPolicy::default().with_max_extra_bind_groups(limit);
            let wgsl = admit_glyph_material_wgsl(&source, &policy);
            let wesl = admit_glyph_material_wesl(
                &[ShaderModuleSource::new("app::glyph", &module)],
                "app::glyph",
                ShaderFeatureFlags::default(),
                &policy,
            );
            if (2..=3).contains(&group) && group - 1 <= limit {
                let (code, reflected) = wesl.unwrap();
                assert_eq!(code.matches("struct GlyphMaterialInput").count(), 1);
                assert!(!code.contains("FretMaterialInstance"));
                for reflection in [wgsl.unwrap(), reflected] {
                    assert_eq!(reflection.bindings()[0].group(), group);
                    assert_eq!(reflection.extra_bind_group_count(), group - 1);
                    assert_eq!(reflection.texture_binding_count(), 1);
                    assert_eq!(reflection.fragment_entry(), "fret_glyph_material");
                    assert_eq!(reflection.vertex_entry(), "");
                }
            } else {
                assert!(
                    wgsl.is_err() && wesl.is_err(),
                    "group={group} limit={limit}"
                );
            }
        }
    }
    let source = format!(
        "enable f16; @group(2) @binding(0) var a: sampler; @group(3) @binding(0) var b: texture_2d<f32>; {GLYPH_FUNCTION}"
    );
    assert!(matches!(
        admit_glyph_material_wgsl(&source, &MaterialAdmissionPolicy::portable()),
        Err(MaterialAdmissionError::ExtensionDisallowed(_))
    ));
    let (code, reflection) =
        custom_glyph_material_wgsl_source(&source, &MaterialAdmissionPolicy::native()).unwrap();
    assert!(code.starts_with("enable f16;"));
    assert_eq!(reflection.extra_bind_group_count(), 2);
    assert_eq!(reflection.bindings().len(), 2);
    assert!(
        admit_glyph_material_wgsl(
            &source,
            &MaterialAdmissionPolicy::native().with_max_texture_bindings(0)
        )
        .is_err()
    );
}

#[test]
fn glyph_admission_requires_one_managed_function_with_the_exact_signature() {
    let policy = MaterialAdmissionPolicy::default();
    for bad in [
        format!("// {GLYPH_FUNCTION}"),
        format!("@fragment {GLYPH_FUNCTION}"),
        format!("{GLYPH_FUNCTION} {GLYPH_FUNCTION}"),
        format!("struct GlyphMaterialInput {{ x:f32 }} {GLYPH_FUNCTION}"),
        GLYPH_FUNCTION.replace("GlyphMaterialInput", "FretVertex"),
        GLYPH_FUNCTION.replace("input: GlyphMaterialInput", ""),
        GLYPH_FUNCTION.replace(
            "input: GlyphMaterialInput",
            "input: GlyphMaterialInput, other: f32",
        ),
        GLYPH_FUNCTION.replace("vec4<f32>", "vec4<u32>"),
        GLYPH_FUNCTION.replace("vec4<f32>", "vec3<f32>"),
        GLYPH_FUNCTION.replace("fret_glyph_material", "other"),
    ] {
        assert!(admit_glyph_material_wgsl(&bad, &policy).is_err(), "{bad}");
        assert!(
            admit_glyph_material_wesl(
                &[ShaderModuleSource::new("app::bad", &bad)],
                "app::bad",
                ShaderFeatureFlags::default(),
                &policy
            )
            .is_err(),
            "{bad}"
        );
    }
}

const ENTRY_POINTS: &str = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    return vec4f(fret_clip_coverage(input, fret_instances[input.instance].clip));
}
";

fn admit(source: &str) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    admit_material_wgsl(
        source,
        "vs_main",
        "fs_main",
        &MaterialAdmissionPolicy::default(),
    )
}

#[test]
fn wgsl_reflects_groups_payload_words_and_a_stable_digest() {
    let source = format!(
        r"
// @group(0) @binding(0) var reserved: sampler;
/* ignored /* @group(4) */ and atomic<u32> */
diagnostic(off, derivative_uniformity);
alias Sampled = texture_2d<f32>;
@binding(5u) @group(0x3) var tex: Sampled;
@group(1) @binding(2) var samp: sampler_comparison;
@payload(tint, 16, 16)
fn tint(material: FretMaterialInstance) -> vec4f {{
    let first = fret_material_payload_vec4(material, 0u,).g;
    let last = material.payload[(3)][2];
    return vec4f(first + f32(last));
}}
{ENTRY_POINTS}"
    );
    let (wgsl, reflected) = custom_material_wgsl_source(
        &source,
        "vs_main",
        "fs_main",
        &MaterialAdmissionPolicy::default(),
    )
    .unwrap();
    assert_eq!(reflected, admit(&source).unwrap());
    assert_eq!(
        reflected.digest(),
        admit(&source.replace('\n', "\r\n")).unwrap().digest()
    );
    assert_eq!(reflected.source_bytes(), source.len());
    assert_eq!(
        (reflected.vertex_entry(), reflected.fragment_entry()),
        ("vs_main", "fs_main")
    );
    assert_eq!(reflected.extra_bind_group_count(), 3);
    assert_eq!(
        (
            reflected.texture_binding_count(),
            reflected.sampler_binding_count()
        ),
        (1, 1)
    );
    assert!(reflected.uses_fret_clip_coverage());
    let [sampler, texture] = reflected.bindings() else {
        panic!("expected two bindings");
    };
    assert_eq!(
        (
            sampler.group(),
            sampler.binding(),
            sampler.kind(),
            sampler.name()
        ),
        (1, 2, MaterialBindingKind::Sampler, "samp")
    );
    assert_eq!(
        (
            texture.group(),
            texture.binding(),
            texture.kind(),
            texture.name()
        ),
        (3, 5, MaterialBindingKind::Texture, "tex")
    );
    let [tint] = reflected.payload_fields() else {
        panic!("expected tint annotation");
    };
    assert_eq!(
        (
            tint.name(),
            tint.slot_index(),
            tint.offset_bytes(),
            tint.size_bytes()
        ),
        ("tint", 1, 16, 16)
    );
    assert_eq!(
        reflected.payload_words_referenced(),
        (1 << 1) | (0b1111 << 4) | (1 << 14)
    );
    assert!(!wgsl.contains("@payload"));
    assert!(
        wgsl.find("diagnostic(off, derivative_uniformity);")
            .unwrap()
            < wgsl.find("struct FretGlobals").unwrap()
    );
    assert_eq!(wgsl.matches("var<uniform> fret_globals").count(), 1);
}

#[test]
fn wesl_admission_links_dependencies_and_budgets_the_authored_modules() {
    let root = format!(
        "import fret::prelude;\nimport hud::color::{{gain}};\n{ENTRY_POINTS}\nfn tone() -> f32 {{ return gain(); }}"
    );
    let color = "import fret::prelude;\n@group(1) @binding(0) var<uniform> intensity: f32;\nfn gain() -> f32 { return intensity; }\n@if(experimental) fn unselected() { let x = atomicLoad(); }";
    let modules = [
        ShaderModuleSource::new("hud::main", &root),
        ShaderModuleSource::new("hud::color", color),
    ];
    let policy = MaterialAdmissionPolicy::default();
    let admit = |modules: &[ShaderModuleSource<'_>], policy: &MaterialAdmissionPolicy| {
        admit_material_wesl(
            modules,
            "hud::main",
            ShaderFeatureFlags::default(),
            "vs_main",
            "fs_main",
            policy,
        )
    };
    let (wgsl, reflection) = admit(&modules, &policy).unwrap();
    assert_eq!(wgsl.matches("var<uniform> fret_globals").count(), 1);
    assert!(wgsl.contains("return intensity;"));
    assert!(!wgsl.contains("unselected"));
    assert_eq!(
        reflection.bindings()[0].kind(),
        MaterialBindingKind::UniformBuffer
    );
    assert_eq!(reflection.source_bytes(), root.len() + color.len());
    let root_crlf = root.replace('\n', "\r\n");
    let color_crlf = color.replace('\n', "\r\n");
    let crlf = [
        ShaderModuleSource::new("hud::color", &color_crlf),
        ShaderModuleSource::new("hud::main", &root_crlf),
    ];
    assert_eq!(
        reflection.digest(),
        admit(&crlf, &policy).unwrap().1.digest()
    );
    assert_eq!(
        admit(&modules, &policy.with_max_module_count(1)),
        Err(MaterialAdmissionError::TooManyModules { count: 2, limit: 1 })
    );
    assert_eq!(
        admit(&modules, &policy.with_max_source_bytes(root.len())),
        Err(MaterialAdmissionError::SourceTooLarge {
            bytes: root.len() + color.len(),
            limit: root.len()
        })
    );
    assert!(matches!(
        admit(&modules[..1], &policy),
        Err(MaterialAdmissionError::ComposeFailed(
            ShaderComposeError::MissingModule { .. }
        ))
    ));
    let rogue = ShaderModuleSource::new(
        "hud::color",
        "@group(0) @binding(3) var<uniform> intensity: f32; fn gain() -> f32 { return intensity; }",
    );
    assert_eq!(
        admit(&[modules[0], rogue], &policy),
        Err(MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 3 })
    );
}

#[test]
fn every_policy_limit_and_permission_is_monotonic() {
    let policy = MaterialAdmissionPolicy::default();
    macro_rules! limit {
        ($get:ident, $set:ident, $default:expr) => {{
            assert_eq!(policy.$get(), $default);
            assert_eq!(policy.$set(1_000_000), policy);
            let tight = policy.$set(1);
            assert_eq!(tight.$get(), 1);
            assert_eq!(tight.$set(2), tight);
            assert_eq!(tight.$set(0).$get(), 0);
            assert_eq!(policy.tighten(tight), tight);
            assert_eq!(tight.tighten(policy), tight);
        }};
    }
    limit!(max_source_bytes, with_max_source_bytes, 65_536);
    limit!(max_module_count, with_max_module_count, 16);
    limit!(max_extra_bind_groups, with_max_extra_bind_groups, 3);
    limit!(max_bindings_per_group, with_max_bindings_per_group, 8);
    limit!(max_texture_bindings, with_max_texture_bindings, 4);
    limit!(max_sampler_bindings, with_max_sampler_bindings, 4);
    limit!(
        max_storage_buffer_bindings,
        with_max_storage_buffer_bindings,
        2
    );
    limit!(
        max_uniform_buffer_bindings,
        with_max_uniform_buffer_bindings,
        4
    );
    limit!(max_payload_bytes, with_max_payload_bytes, 64);
    limit!(
        max_statement_complexity,
        with_max_statement_complexity,
        2_048
    );
    let enabled = MaterialAdmissionPolicy::with_resource_permissions(true, true, true);
    assert_eq!(enabled.tighten(policy), policy);
    assert_eq!(policy.tighten(enabled), policy);
    let first = MaterialAdmissionPolicy::with_resource_permissions(true, false, true)
        .with_max_payload_bytes(16);
    let second = MaterialAdmissionPolicy::with_resource_permissions(false, true, true)
        .with_max_texture_bindings(1);
    let intersected = first.tighten(second);
    assert_eq!(intersected, second.tighten(first));
    assert_eq!(intersected, intersected.tighten(intersected));
    assert!(
        !intersected.allow_storage_textures()
            && !intersected.allow_read_write_storage()
            && intersected.allow_atomics()
    );
    assert_eq!(
        (
            intersected.max_payload_bytes(),
            intersected.max_texture_bindings()
        ),
        (16, 1)
    );
}

#[test]
fn rejects_missing_or_spoofed_entry_points() {
    let fragment = "@fragment fn fs_main() -> @location(0) vec4f { return vec4f(0.0); }";
    for prefix in [
        "// @vertex fn vs_main() {}\n",
        "/* @vertex fn vs_main() {} /* inner */ */",
        r#"fn quoted() { let x = "\" @vertex fn vs_main() {}"; }"#,
        "@fragment fn vs_main() {}",
    ] {
        assert_eq!(
            admit(&format!("{prefix}{fragment}")),
            Err(MaterialAdmissionError::MissingEntryPoint {
                stage: "vertex",
                expected: "vs_main".into()
            })
        );
    }
    assert_eq!(
        admit(&ENTRY_POINTS.replace("fs_main", "not_the_fragment")),
        Err(MaterialAdmissionError::MissingEntryPoint {
            stage: "fragment",
            expected: "fs_main".into()
        })
    );
}

#[test]
fn rejects_reserved_groups_duplicates_and_unpermitted_resources() {
    for (declarations, expected) in [
        (
            "// line comment\r@binding(2) @group(0x0u) var<uniform> own_clip: vec4f;",
            MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 2 },
        ),
        (
            "// line comment\u{2028}@group(0) @binding(9) var<uniform> own: f32;",
            MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 9 },
        ),
        (
            "@group(4u) @binding(0) var tex: texture_2d<f32>;",
            MaterialAdmissionError::BindGroupOutOfRange {
                group: 4,
                max_group: 3,
            },
        ),
        (
            "@group(1) @binding(2) var a: sampler; @binding(0x2) @group(1) var b: sampler;",
            MaterialAdmissionError::DuplicateBinding {
                group: 1,
                binding: 2,
            },
        ),
        (
            "alias Image = texture_storage_2d<rgba8unorm, write>; @group(1) @binding(0) var tex: Image;",
            MaterialAdmissionError::StorageTexturesDisallowed,
        ),
        (
            "@group(1) @binding(0) var<storage, read_write> data: array<u32>;",
            MaterialAdmissionError::ReadWriteStorageDisallowed,
        ),
        (
            "var<workgroup> state: atomic<u32>;",
            MaterialAdmissionError::AtomicsDisallowed,
        ),
        (
            "fn update() { atomicAdd(&state, 1u); }",
            MaterialAdmissionError::AtomicsDisallowed,
        ),
    ] {
        assert_eq!(
            admit(&format!("{declarations}\n{ENTRY_POINTS}")),
            Err(expected)
        );
    }
    assert!(matches!(
        admit(&format!(
            "const GROUP: u32 = 0u; @group(GROUP) @binding(0) var tex: sampler; {ENTRY_POINTS}"
        )),
        Err(MaterialAdmissionError::ComposeFailed(
            ShaderComposeError::Syntax { .. }
        ))
    ));
    assert!(matches!(
        admit(&format!(
            "@group(1) @binding(0) var<uniform> values: binding_array<vec4f, 8>; {ENTRY_POINTS}"
        )),
        Err(MaterialAdmissionError::BindingArraysDisallowed)
    ));

    let source = format!(
        "
            @group(1) @binding(0) var storage_image: texture_storage_2d<rgba8unorm, write>;
            @group(2) @binding(0) var<storage, read_write> counters: array<atomic<u32>>;
            {ENTRY_POINTS}"
    );
    let policy = MaterialAdmissionPolicy::with_resource_permissions(true, true, true);
    let reflection = admit_material_wgsl(&source, "vs_main", "fs_main", &policy).unwrap();
    assert_eq!(
        reflection.bindings()[0].kind(),
        MaterialBindingKind::StorageTexture
    );
    assert_eq!(
        reflection.bindings()[1].kind(),
        MaterialBindingKind::StorageBufferReadWrite
    );
}

#[test]
fn enforces_source_binding_and_complexity_budgets() {
    let policy = MaterialAdmissionPolicy::default();
    let admit = |source: &str, policy: MaterialAdmissionPolicy| {
        admit_material_wgsl(source, "vs_main", "fs_main", &policy)
    };
    assert_eq!(
        admit(ENTRY_POINTS, policy.with_max_source_bytes(1)),
        Err(MaterialAdmissionError::SourceTooLarge {
            bytes: ENTRY_POINTS.len(),
            limit: 1
        })
    );
    assert_eq!(
        admit(ENTRY_POINTS, policy.with_max_module_count(0)),
        Err(MaterialAdmissionError::TooManyModules { count: 1, limit: 0 })
    );
    let loops =
        format!("fn loops() {{ for (var i = 0; i < 2; i++) {{ continue; }} }} {ENTRY_POINTS}");
    assert_eq!(
        admit(&loops, policy.with_max_statement_complexity(31)),
        Err(MaterialAdmissionError::ComplexityBudgetExceeded {
            score: 32,
            limit: 31
        })
    );
    let grouped = format!(
        "@group(1) @binding(0) var a: sampler; @group(1) @binding(1) var b: sampler; {ENTRY_POINTS}"
    );
    assert_eq!(
        admit(&grouped, policy.with_max_bindings_per_group(1)),
        Err(MaterialAdmissionError::TooManyBindingsInGroup {
            group: 1,
            count: 2,
            limit: 1
        })
    );
    for (declaration, resource, limited) in [
        (
            "var tex: texture_2d<f32>;",
            "texture",
            policy.with_max_texture_bindings(0),
        ),
        (
            "var samp: sampler;",
            "sampler",
            policy.with_max_sampler_bindings(0),
        ),
        (
            "var<uniform> gain: f32;",
            "uniform buffer",
            policy.with_max_uniform_buffer_bindings(0),
        ),
        (
            "var<storage, read> samples: array<u32>;",
            "storage buffer",
            policy.with_max_storage_buffer_bindings(0),
        ),
    ] {
        let source = format!("@group(1) @binding(0) {declaration} {ENTRY_POINTS}");
        assert_eq!(
            admit(&source, limited),
            Err(MaterialAdmissionError::ResourceBudgetExceeded {
                resource,
                count: 1,
                limit: 0
            })
        );
    }
}

#[test]
fn payload_indices_and_dynamic_reads_obey_the_byte_ceiling() {
    for read in [
        "material.payload[4]",
        "material.payload[0x4u].x",
        "fret_material_payload_vec4(material, (4u)).r",
    ] {
        let source =
            format!("fn read(material: FretMaterialInstance) {{ let x = {read}; }} {ENTRY_POINTS}");
        assert_eq!(
            admit(&source),
            Err(MaterialAdmissionError::PayloadOutOfRange {
                accessed_bytes: 80,
                limit: 64
            })
        );
    }
    let dynamic = format!(
        "fn read(item: FretMaterialInstance, i: u32) -> u32 {{ return item.payload[i].x; }} {ENTRY_POINTS}"
    );
    assert_eq!(admit(&dynamic).unwrap().payload_words_referenced(), 0x1111);
    let limited = MaterialAdmissionPolicy::default().with_max_payload_bytes(51);
    assert_eq!(
        admit_material_wgsl(&dynamic, "vs_main", "fs_main", &limited),
        Err(MaterialAdmissionError::PayloadOutOfRange {
            accessed_bytes: 52,
            limit: 51
        })
    );
    assert_eq!(
        admit(&format!("@payload(over, 60, 8) {ENTRY_POINTS}")),
        Err(MaterialAdmissionError::PayloadOutOfRange {
            accessed_bytes: 68,
            limit: 64
        })
    );
}

#[test]
fn clip_coverage_requires_fragment_entry_reachability() {
    let unused_helper = r"
            fn dead_clip(input: FretVertex) -> f32 {
                return fret_clip_coverage(input, fret_instances[input.instance].clip);
            }
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
                return fret_quad_vertex(v, i, 0.0);
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
                return vec4f(1.0);
            }
        ";
    assert!(!admit(unused_helper).unwrap().uses_fret_clip_coverage());

    let vertex_only = r"
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
                let out = fret_quad_vertex(v, i, 0.0);
                let cov = fret_clip_coverage(out, 0u);
                return out;
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
                return vec4f(1.0);
            }
        ";
    assert!(!admit(vertex_only).unwrap().uses_fret_clip_coverage());

    let transitive_helper = r"
            fn inner_clip(input: FretVertex, clip: u32) -> f32 {
                return fret_clip_coverage(input, clip);
            }
            fn outer_clip(input: FretVertex) -> f32 {
                return inner_clip(input, fret_instances[input.instance].clip);
            }
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
                return fret_quad_vertex(v, i, 0.0);
            }
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
                return vec4f(outer_clip(input));
            }
        ";
    assert!(admit(transitive_helper).unwrap().uses_fret_clip_coverage());
}

#[test]
fn payload_inspection_scopes_to_material_instances_and_ignores_local_arrays() {
    let local_array = format!(
        r"
            struct LocalPacket {{
                payload: array<f32, 8>,
            }}
            fn sample_local(pkt: LocalPacket) -> f32 {{
                var payload: array<f32, 8>;
                let copy = pkt.payload;
                return payload[4] + pkt.payload[6] + copy[7];
            }}
            {ENTRY_POINTS}"
    );
    let reflected = admit(&local_array).unwrap();
    assert_eq!(reflected.payload_words_referenced(), 0);

    for bad in [
        "let inst = fret_instances[input.instance]; let x = inst.payload[4];",
        "let x = fret_instances[input.instance].payload[4];",
        "let x = fret_material_instances[input.instance].payload[4];",
        "let x = fret_material_instance(input.instance).payload[4];",
        "let inst = fret_instances[input.instance]; let alias = inst; let x = alias.payload[4];",
        "let inst = fret_instances[input.instance]; let p = inst.payload; let x = p[4];",
    ] {
        let source = format!(
            r"
                @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{
                    return fret_quad_vertex(v, i, 0.0);
                }}
                @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{
                    {bad}
                    return vec4f(f32(x.x));
                }}"
        );
        assert_eq!(
            admit(&source),
            Err(MaterialAdmissionError::PayloadOutOfRange {
                accessed_bytes: 80,
                limit: 64
            }),
            "{bad}"
        );
    }
}

#[test]
fn complexity_scores_expressions_and_rejects_unbounded_loops() {
    for bad_loop in [
        "fn spin() { var x = 0.0; loop { x = x + 1.0; } }",
        "fn nested_for() { loop { for (var i = 0; i < 4; i++) { break; } } }",
        "fn nested_switch(v: u32) { loop { switch v { case 0u: { break; } default: {} } } }",
    ] {
        assert_eq!(
            admit(&format!("{bad_loop}\n{ENTRY_POINTS}")),
            Err(MaterialAdmissionError::UnboundedLoop),
            "{bad_loop}"
        );
    }

    let bounded_loop = format!(
        "fn bounded() -> f32 {{ var i = 0u; loop {{ i = i + 1u; if i >= 4u {{ break; }} }} return f32(i); }}\n{ENTRY_POINTS}"
    );
    let reflected = admit(&bounded_loop).unwrap();
    assert!(reflected.statement_complexity() >= 64);

    let continuing_loop = format!(
        "fn bounded_cont() -> f32 {{ var i = 0u; loop {{ continuing {{ i = i + 1u; break if i >= 4u; }} }} return f32(i); }}\n{ENTRY_POINTS}"
    );
    assert!(admit(&continuing_loop).is_ok());

    let expr_chain = "x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x + x";
    let heavy_single_stmt =
        format!("fn heavy(x: f32) -> f32 {{ return {expr_chain}; }}\n{ENTRY_POINTS}");
    let policy = MaterialAdmissionPolicy::default().with_max_statement_complexity(32);
    assert!(matches!(
        admit_material_wgsl(&heavy_single_stmt, "vs_main", "fs_main", &policy),
        Err(MaterialAdmissionError::ComplexityBudgetExceeded { score, limit: 32 }) if score > 32
    ));
}

#[test]
fn streaming_sha256_matches_known_answers_across_block_boundaries() {
    let million = vec![b'a'; 1_000_000];
    for (input, expected) in [
        (
            &b""[..],
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            b"abc",
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
        ),
        (
            &[b'a'; 64],
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
        ),
        (
            million.as_slice(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0",
        ),
    ] {
        for chunk_size in [1, 7, 55, 63, 64, 65, 131, input.len().max(1)] {
            let mut stream = Sha256::new();
            for chunk in input.chunks(chunk_size) {
                stream.update(chunk);
                stream.update(&[]);
            }
            assert_eq!(
                MaterialShaderDigest(stream.finish()).to_hex(),
                expected,
                "length {}, chunk {chunk_size}",
                input.len()
            );
        }
    }
}

#[test]
fn shader_sha256_matches_reference_vectors_and_binds_digest_inputs() {
    assert_eq!(
        MaterialShaderDigest(sha256(b"abc")).to_hex(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let input: [u8; 56] = std::array::from_fn(|i| i as u8);
    assert_eq!(
        MaterialShaderDigest(sha256(&input)).to_string(),
        "da2ae4d6b36748f2a318f23e7ab1dfdf45acdc9d049bd80e59de82a60895f562"
    );
    let digest = MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_main", "fs_main", 0);
    assert_ne!(
        digest,
        MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_other", "fs_main", 0)
    );
    assert_ne!(
        digest,
        MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_main", "fs_other", 0)
    );
    assert_ne!(
        digest,
        MaterialShaderDigest::from_source(ENTRY_POINTS, "vs_main", "fs_main", 1)
    );
}

fn compose(modules: &[ShaderModuleSource<'_>]) -> Result<String, ShaderComposeError> {
    ShaderComposer::new(modules).compose("hud::main", ShaderFeatureFlags::default())
}

#[test]
fn includes_private_dependencies_once_across_named_imports_and_guards() {
    let source = [
        ShaderModuleSource::new(
            "hud::main",
            r"
                /* ignore /* a nested comment */ import hud::missing; */
                import hud::left::{left};
                import hud::right::{right};
                @if(!unknown) { @if(unknown) import hud::missing::{none}; }
                fn entry() -> f32 { return left() + right(); }
            ",
        ),
        ShaderModuleSource::new(
            "hud::left",
            r"
                import fret::prelude;
                import hud::shared::{shared};
                fn left() -> f32 { return shared(); }
            ",
        ),
        ShaderModuleSource::new(
            "hud::right",
            r"
                import fret::prelude;
                import hud::shared::{shared};
                fn right() -> f32 { return shared(); }
            ",
        ),
        ShaderModuleSource::new(
            "hud::shared",
            r"
                const SHARED_GAIN: f32 = 0.6;
                fn shared() -> f32 { return SHARED_GAIN; }
                fn unused() -> f32 { return 0.0; }
            ",
        ),
    ];
    let output = compose(&source).unwrap();
    assert_eq!(output.matches("@group(0) @binding(1)").count(), 1);
    assert_eq!(output.matches("fn shared(").count(), 1);
    assert_eq!(output.matches("const SHARED_GAIN").count(), 1);
    assert!(!output.contains("fn unused("));
    assert!(!output.contains("hud::missing"));
    assert_eq!(
        output,
        compose(&source.into_iter().rev().collect::<Vec<_>>()).unwrap()
    );
}

#[test]
fn reports_missing_modules_symbols_cycles_and_abi_collisions() {
    let main = ShaderModuleSource::new("hud::main", "import hud::dep::{gain};");
    assert_eq!(
        compose(&[main]),
        Err(ShaderComposeError::MissingModule {
            module: "hud::dep".into()
        })
    );
    let empty = ShaderModuleSource::new("hud::dep", "fn other() {}");
    assert_eq!(
        compose(&[main, empty]),
        Err(ShaderComposeError::MissingSymbol {
            module: "hud::dep".into(),
            symbol: "gain".into()
        })
    );
    let cyclic = ShaderModuleSource::new("hud::dep", "import hud::main::{entry}; fn gain() {}");
    assert_eq!(
        compose(&[main, cyclic]),
        Err(ShaderComposeError::ImportCycle {
            chain: ["hud::main", "hud::dep", "hud::main"]
                .map(str::to_owned)
                .to_vec()
        })
    );
    let colliding = ShaderModuleSource::new(
        "hud::main",
        "import fret::prelude; fn fret_quad_vertex() {}",
    );
    assert_eq!(
        compose(&[colliding]),
        Err(ShaderComposeError::DuplicateSymbol {
            symbol: "fret_quad_vertex".into(),
            first: "fret::prelude".into(),
            second: "hud::main".into()
        })
    );
}

#[test]
fn frame_quad_and_backdrop_preludes_expose_globals_dither_and_headroom_once() {
    assert!(QUAD_BACKDROP_SHADER_PRELUDE.starts_with(QUAD_SHADER_PRELUDE));
    for prelude in [
        FRAME_SHADER_PRELUDE,
        QUAD_SHADER_PRELUDE,
        QUAD_BACKDROP_SHADER_PRELUDE,
    ] {
        assert_eq!(prelude.matches("time_seconds: f32,").count(), 1);
        assert_eq!(prelude.matches("layer_origin_px: vec2<f32>,").count(), 1);
        assert!(
            prelude.find("time_seconds: f32,").unwrap()
                < prelude.find("layer_origin_px: vec2<f32>,").unwrap()
        );
        assert_eq!(
            prelude.matches("const FRET_DITHER_SDR: u32 = 32u;").count(),
            1
        );
        assert_eq!(
            prelude
                .matches("const FRET_DITHER_HARDWARE_SRGB: u32 = 64u;")
                .count(),
            1
        );
        assert_eq!(prelude.matches("fn fret_dither_sdr(").count(), 1);
        assert_eq!(prelude.matches("fn fret_hdr_headroom() -> f32").count(), 1);
    }
    for symbol in [
        "struct FretBackdropParams",
        "const FRET_BACKDROP_DECODE_SRGB: u32 = 1u;",
        "const FRET_BACKDROP_HAS_BLURRED: u32 = 2u;",
        "@group(1) @binding(0) var fret_backdrop_sharp: texture_2d<f32>;",
        "@group(1) @binding(1) var fret_backdrop_blurred: texture_2d<f32>;",
        "@group(1) @binding(2) var fret_backdrop_sampler: sampler;",
        "@group(1) @binding(3) var<uniform> fret_backdrop: FretBackdropParams;",
        "fn fret_backdrop_decode_sharp(",
        "fn fret_sample_backdrop_raw(",
        "fn fret_sample_backdrop_blurred(",
        "fn fret_backdrop_vibrancy(",
    ] {
        assert!(!QUAD_SHADER_PRELUDE.contains(symbol), "{symbol}");
        assert_eq!(
            QUAD_BACKDROP_SHADER_PRELUDE.matches(symbol).count(),
            1,
            "{symbol}"
        );
    }
}

#[test]
fn backdrop_materials_reserve_groups_zero_and_one_and_keep_quad_admission_rules() {
    let portable = MaterialAdmissionPolicy::portable();
    let native = MaterialAdmissionPolicy::native();

    for group in 0..=8 {
        let source = format!("@group({group}) @binding(0) var samp: sampler;\n{ENTRY_POINTS}");
        let module = format!("import fret::prelude;\n{source}");
        for (policy, max) in [
            (portable, 3),
            (native, 7),
            (portable.with_max_extra_bind_groups(1), 2),
            (portable.with_max_extra_bind_groups(0), 1),
        ] {
            let wgsl = admit_backdrop_material_wgsl(&source, "vs_main", "fs_main", &policy);
            let wesl = admit_backdrop_material_wesl(
                &[ShaderModuleSource::new("app::glass", &module)],
                "app::glass",
                ShaderFeatureFlags::default(),
                "vs_main",
                "fs_main",
                &policy,
            );
            if group == 0 {
                assert_eq!(
                    wgsl,
                    Err(MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 0 })
                );
                assert_eq!(
                    wesl,
                    Err(MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 0 })
                );
            } else if group == 1 {
                assert_eq!(
                    wgsl,
                    Err(MaterialAdmissionError::ForbiddenBackdropGroupDeclaration { binding: 0 })
                );
                assert_eq!(
                    wesl,
                    Err(MaterialAdmissionError::ForbiddenBackdropGroupDeclaration { binding: 0 })
                );
            } else if group <= max {
                let (code, reflected) = wesl.unwrap();
                assert_eq!(code.matches("struct FretBackdropParams").count(), 1);
                assert_eq!(code.matches("var<uniform> fret_backdrop").count(), 1);
                for reflection in [wgsl.unwrap(), reflected] {
                    assert_eq!(reflection.bindings()[0].group(), group);
                    assert_eq!(reflection.extra_bind_group_count(), group - 1);
                    assert_eq!(reflection.sampler_binding_count(), 1);
                    assert_eq!(
                        (reflection.vertex_entry(), reflection.fragment_entry()),
                        ("vs_main", "fs_main")
                    );
                    assert!(reflection.uses_fret_clip_coverage());
                }
            } else {
                assert_eq!(
                    wgsl,
                    Err(MaterialAdmissionError::BindGroupOutOfRange {
                        group,
                        max_group: max,
                    })
                );
                assert!(wesl.is_err());
            }
        }
    }
}

#[test]
fn backdrop_material_wgsl_and_wesl_reflect_payload_clip_and_non_glyph_identifiers() {
    let source = r"
diagnostic(off, derivative_uniformity);
@group(2) @binding(0) var<uniform> glass_tint: vec4<f32>;
@group(2) @binding(1) var atlas: texture_2d<f32>;

@payload(glass, 0, 16)
fn shade_glass(input: FretVertex) -> vec4<f32> {
    let item = fret_instances[input.instance];
    let params = fret_material_payload_vec4(item, 0u);
    let clip = fret_clip_coverage(input, item.clip);
    let raw = fret_sample_backdrop_raw(input.position.xy);
    let blurred = fret_sample_backdrop_blurred(input.position.xy);
    let vibrant = fret_backdrop_vibrancy(mix(raw.rgb, blurred.rgb, params.x), fret_backdrop.saturation);
    let headroom = fret_hdr_headroom();
    let color = vec4<f32>(vibrant * glass_tint.rgb * headroom, 1.0) * (clip * fret_material_opacity(item));
    return fret_dither_sdr(fret_target_color(color), input.position.xy + fret_globals.layer_origin_px);
}

@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}

@fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    return shade_glass(input);
}
";
    let policy = MaterialAdmissionPolicy::portable();
    let (assembled, reflected) =
        custom_backdrop_material_wgsl_source(source, "vs_main", "fs_main", &policy).unwrap();
    assert_eq!(
        reflected,
        admit_backdrop_material_wgsl(source, "vs_main", "fs_main", &policy).unwrap()
    );
    assert!(!assembled.contains("@payload"));
    assert!(
        assembled
            .find("diagnostic(off, derivative_uniformity);")
            .unwrap()
            < assembled.find("struct FretGlobals").unwrap()
    );
    assert_eq!(assembled.matches("struct FretBackdropParams").count(), 1);
    assert_eq!(
        assembled
            .matches("fn fret_sample_backdrop_blurred(")
            .count(),
        1
    );
    assert_eq!(reflected.extra_bind_group_count(), 1);
    assert_eq!(reflected.bindings().len(), 2);
    assert_eq!(reflected.bindings()[0].group(), 2);
    assert_eq!(reflected.bindings()[1].name(), "atlas");
    assert_eq!(reflected.texture_binding_count(), 1);
    assert!(reflected.uses_fret_clip_coverage());
    assert_eq!(reflected.payload_fields().len(), 1);
    assert_eq!(reflected.payload_fields()[0].name(), "glass");
    assert_eq!(reflected.payload_words_referenced(), 0b1111);

    let wesl_module = format!(
        "import fret::prelude::{{FretVertex, FretBackdropParams, fret_globals, fret_backdrop, fret_instances, fret_quad_vertex, fret_clip_coverage, fret_material_opacity, fret_material_payload_vec4, fret_sample_backdrop_raw, fret_sample_backdrop_blurred, fret_backdrop_vibrancy, fret_hdr_headroom, fret_target_color, fret_dither_sdr}};\n{source}"
    );
    let (wesl_wgsl, wesl_reflected) = admit_backdrop_material_wesl(
        &[ShaderModuleSource::new("app::frosted", &wesl_module)],
        "app::frosted",
        ShaderFeatureFlags::default(),
        "vs_main",
        "fs_main",
        &policy,
    )
    .unwrap();
    assert_eq!(wesl_wgsl.matches("struct FretBackdropParams").count(), 1);
    assert_eq!(wesl_reflected.extra_bind_group_count(), 1);
    assert!(wesl_reflected.uses_fret_clip_coverage());
    assert_eq!(wesl_reflected.payload_words_referenced(), 0b1111);

    let unclipped = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4<f32> {
    return fret_sample_backdrop_raw(input.position.xy);
}
";
    assert!(
        !admit_backdrop_material_wgsl(unclipped, "vs_main", "fs_main", &policy)
            .unwrap()
            .uses_fret_clip_coverage()
    );

    let colliding =
        format!("import fret::prelude;\nfn fret_sample_backdrop_raw() {{}}\n{ENTRY_POINTS}");
    assert_eq!(
        admit_backdrop_material_wesl(
            &[ShaderModuleSource::new("app::bad", &colliding)],
            "app::bad",
            ShaderFeatureFlags::default(),
            "vs_main",
            "fs_main",
            &policy,
        ),
        Err(MaterialAdmissionError::ComposeFailed(
            ShaderComposeError::DuplicateSymbol {
                symbol: "fret_sample_backdrop_raw".into(),
                first: "fret::prelude".into(),
                second: "app::bad".into(),
            }
        ))
    );
}
