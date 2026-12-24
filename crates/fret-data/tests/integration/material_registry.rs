use fret_data::{asset::material::*, schema::UniformDescriptor};
use fret_render::{MaterialAdmissionPolicy, admit_material_wgsl};
use fret_render::{MaterialId, MaterialShaderReflection};

use fret_data::schema::{UniformSemantic, UniformType};

fn field(name: &str, kind: UniformType, offset: u32) -> UniformDescriptor {
    UniformDescriptor {
        name: name.into(),
        kind,
        offset,
        semantic: None,
        required: true,
        default: None,
    }
}

#[test]
fn digest_checks_reflection_and_normalizes_uniform_order() {
    let mut color = field("tint", UniformType::Vec4, 0);
    color.semantic = Some(UniformSemantic::LinearRgba);
    let mut gain = field("intensity", UniformType::Float, 16);
    let digest = MaterialLayoutDigest::from_uniforms(&[color.clone(), gain.clone()]).unwrap();
    gain.required = false;
    assert_eq!(
        MaterialLayoutDigest::from_uniforms(&[gain.clone(), color.clone()]).unwrap(),
        digest,
    );
    assert_eq!(digest.as_str().len(), 64);
    color.semantic = None;
    assert_ne!(
        MaterialLayoutDigest::from_uniforms(&[color.clone(), gain.clone()]).unwrap(),
        digest
    );
    gain.offset = 4;
    assert!(MaterialLayoutDigest::from_uniforms(&[color, gain]).is_err());
    assert!(MaterialLayoutDigest::from_uniforms(&[field("bad", UniformType::Vec3, 4)]).is_err());
}

fn reflect_payload(expression: &str) -> MaterialShaderReflection {
    let source = format!(
        r"
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{
                return fret_quad_vertex(v, i, 0.0);
            }}
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{
                let item = fret_instances[input.instance];
                return vec4f({expression});
            }}"
    );
    admit_material_wgsl(
        &source,
        "vs_main",
        "fs_main",
        &MaterialAdmissionPolicy::default(),
    )
    .unwrap()
}

#[test]
fn reflection_matches_the_digest_and_only_reads_declared_uniform_words() {
    let layout = [
        field("gain", UniformType::Float, 0),
        field("tint", UniformType::Vec4, 16),
        field("offset", UniformType::Vec3, 32),
    ];
    let digest = MaterialLayoutDigest::from_uniforms(&layout).unwrap();
    let reflection = reflect_payload(
        "fret_material_payload_vec4(item, 1u) * fret_material_payload_vec4(item, 0u).x",
    );
    assert_eq!(
        validate_shader_reflection_against_layout(&layout, digest.clone(), &reflection),
        Ok(())
    );
    for (expression, offset_bytes) in [
        ("fret_material_payload_vec4(item, 0u).y", 4),
        ("fret_material_payload_vec4(item, 2u).w", 44),
        ("f32(item.payload[3u][0u])", 48),
    ] {
        let reflection = reflect_payload(expression);
        assert_eq!(
            validate_shader_reflection_against_layout(&layout, digest.clone(), &reflection),
            Err(MaterialLayoutReflectionError::PayloadWordOutsideLayout {
                offset_bytes,
                declared_extent_bytes: 44
            })
        );
    }
    let stale = MaterialLayoutDigest::from_uniforms(&layout[..2]).unwrap();
    assert_eq!(
        validate_shader_reflection_against_layout(&layout, stale.clone(), &reflection),
        Err(MaterialLayoutReflectionError::DigestMismatch {
            expected: stale,
            actual: digest
        })
    );
}

fn reflect_annotated(annotations: &str, expression: &str) -> MaterialShaderReflection {
    let source = format!(
        r"
            @vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {{
                return fret_quad_vertex(v, i, 0.0);
            }}
            {annotations}
            @fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {{
                let item = fret_instances[input.instance];
                return vec4f({expression});
            }}"
    );
    admit_material_wgsl(
        &source,
        "vs_main",
        "fs_main",
        &MaterialAdmissionPolicy::default(),
    )
    .unwrap()
}

#[test]
fn payload_annotations_must_match_declared_field_names_offsets_and_sizes() {
    let layout = [
        field("gain", UniformType::Float, 0),
        field("tint", UniformType::Vec4, 16),
        field("offset", UniformType::Vec3, 32),
    ];
    let digest = MaterialLayoutDigest::from_uniforms(&layout).unwrap();

    let exact = reflect_annotated(
        "@payload(gain, 0, 4)\n@payload(tint, 16, 16)",
        "fret_material_payload_vec4(item, 1u) * fret_material_payload_vec4(item, 0u).x",
    );
    assert_eq!(
        validate_shader_reflection_against_layout(&layout, digest.clone(), &exact),
        Ok(())
    );

    // Stale moved field occupying another field's valid byte range.
    let moved = reflect_annotated(
        "@payload(gain, 16, 4)",
        "fret_material_payload_vec4(item, 1u).x",
    );
    assert_eq!(
        validate_shader_reflection_against_layout(&layout, digest.clone(), &moved),
        Err(MaterialLayoutReflectionError::PayloadFieldMismatch {
            name: "gain".into(),
            offset_bytes: 16,
            size_bytes: 4,
            declared: Some((0, 4)),
        })
    );

    // Renamed / undeclared field name occupying valid bytes.
    let renamed = reflect_annotated(
        "@payload(stale_gain, 0, 4)",
        "fret_material_payload_vec4(item, 0u).x",
    );
    assert_eq!(
        validate_shader_reflection_against_layout(&layout, digest.clone(), &renamed),
        Err(MaterialLayoutReflectionError::PayloadFieldMismatch {
            name: "stale_gain".into(),
            offset_bytes: 0,
            size_bytes: 4,
            declared: None,
        })
    );

    // Resized field occupying a subset of its declared byte range.
    let resized = reflect_annotated(
        "@payload(tint, 16, 8)",
        "fret_material_payload_vec4(item, 1u).x",
    );
    assert_eq!(
        validate_shader_reflection_against_layout(&layout, digest, &resized),
        Err(MaterialLayoutReflectionError::PayloadFieldMismatch {
            name: "tint".into(),
            offset_bytes: 16,
            size_bytes: 8,
            declared: Some((16, 16)),
        })
    );
}

#[test]
fn failed_shader_layout_checks_leave_the_live_lease_and_revision_intact() {
    let id = MaterialId(7);
    let layout = [field("gain", UniformType::Float, 0)];
    let digest = MaterialLayoutDigest::from_uniforms(&layout).unwrap();
    let mut registry = MaterialRegistry::default();
    let generation = registry.register(id, digest.clone()).unwrap();
    let revision = registry.revision();
    let good = reflect_payload("fret_material_payload_vec4(item, 0u).x");
    let lease = registry
        .validate_shader_reflection(id, generation, &layout, &good)
        .unwrap();
    assert_eq!(lease.id(), id);
    let bad = reflect_payload("fret_material_payload_vec4(item, 0u).y");
    assert!(matches!(
        registry.validate_shader_reflection(id, generation, &layout, &bad),
        Err(MaterialLayoutReflectionError::PayloadWordOutsideLayout {
            offset_bytes: 4,
            ..
        })
    ));
    let mismatched = [field("gain", UniformType::Vec4, 0)];
    assert!(matches!(
        registry.validate_shader_reflection(id, generation, &mismatched, &good),
        Err(MaterialLayoutReflectionError::DigestMismatch { .. })
    ));
    assert_eq!(registry.revision(), revision);
    assert!(registry.accepts(lease));
    assert_eq!(
        registry.resolve(id, Some(generation), &digest),
        Ok(MaterialResolution::Ready(lease))
    );
}

#[test]
fn only_matching_live_generation_and_layout_receive_a_lease() {
    let id = MaterialId(5);
    let layout =
        MaterialLayoutDigest::from_uniforms(&[field("gain", UniformType::Float, 0)]).unwrap();
    let wrong = MaterialLayoutDigest::from_uniforms(&[field("gain", UniformType::U32, 0)]).unwrap();
    let mut registry = MaterialRegistry::default();
    assert_eq!(
        registry.register(MaterialId(0), layout.clone()),
        Err(MaterialRegistryError::ReservedId)
    );
    assert_eq!(
        registry.resolve(MaterialId(0), None, &layout),
        Ok(MaterialResolution::Pending)
    );
    assert_eq!(
        registry.resolve(id, None, &layout),
        Err(MaterialRegistryError::Unregistered)
    );

    let old = registry.register(id, layout.clone()).unwrap();
    assert_eq!(
        registry.resolve(id, None, &layout),
        Err(MaterialRegistryError::GenerationMismatch)
    );
    assert_eq!(
        registry.resolve(id, Some(old), &wrong),
        Err(MaterialRegistryError::LayoutMismatch)
    );
    let MaterialResolution::Ready(old_lease) = registry.resolve(id, Some(old), &layout).unwrap()
    else {
        panic!("expected ready material");
    };
    assert_eq!(old_lease.id(), id);
    assert!(registry.accepts(old_lease));

    let new = registry.register(id, layout.clone()).unwrap();
    assert!(!registry.accepts(old_lease));
    assert!(!registry.retire(id, old));
    assert_eq!(
        registry.resolve(id, Some(old), &layout),
        Err(MaterialRegistryError::GenerationMismatch)
    );
    let MaterialResolution::Ready(new_lease) = registry.resolve(id, Some(new), &layout).unwrap()
    else {
        panic!("expected ready replacement");
    };
    let mut other = MaterialRegistry::default();
    other.register(id, layout.clone()).unwrap();
    assert!(!other.accepts(new_lease));
    assert!(registry.retire(id, new));
    assert!(!registry.accepts(new_lease));
}
