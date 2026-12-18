//! Host registrations for custom material bindings.
//!
//! Publish each renderer registration and its reflected layout through the owning
//! [`DataStore`](crate::DataStore). Bind the authored material to the source passed to
//! [`DataStore::set_registered_material`](crate::DataStore::set_registered_material).
//! A host that queues extracted draws pairs them with the registry revision and discards
//! stale draws before submitting them to a renderer that can reuse material IDs.

use std::{
    collections::{HashMap, hash_map::Entry},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use fret_core::MaterialPaintLease;
use fret_render::{MaterialId, MaterialShaderReflection};
use thiserror::Error;

use crate::schema::{
    DescriptorError, TagSpec, UniformDescriptor, material::UniformField, validate_descriptor,
};

/// The fingerprint of the semantic fields and byte layout of a reflected material block.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct MaterialLayoutDigest(Arc<str>);

impl MaterialLayoutDigest {
    /// Validates reflection and fingerprints the physical layout. Authoring defaults and
    /// requiredness belong to the tag descriptor, while reflection order is immaterial.
    pub fn from_uniforms(uniforms: &[UniformDescriptor]) -> Result<Self, DescriptorError> {
        let mut layout =
            TagSpec::new("material_layout", &[]).try_descriptor("fret", 1, "material_layout")?;
        layout.properties.clear();
        layout.forward_groups.clear();
        layout.material_uniforms.extend_from_slice(uniforms);
        validate_descriptor(&layout)?;
        for uniform in &mut layout.material_uniforms {
            uniform.default = None;
            uniform.required = false;
        }
        layout
            .material_uniforms
            .sort_unstable_by_key(|uniform| uniform.offset);
        Ok(Self(layout.try_digest()?.into()))
    }

    /// Returns the canonical material registration key.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A shader reflection could not be verified against the material's declared layout.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum MaterialLayoutReflectionError {
    /// The uniform descriptors failed schema validation.
    #[error(transparent)]
    InvalidDescriptors(#[from] DescriptorError),
    /// The descriptors fingerprint to a different layout than the one the host expects.
    #[error("material layout digest {actual:?} differs from expected {expected:?}")]
    DigestMismatch {
        /// Layout digest supplied by the host or pinned to the registration.
        expected: MaterialLayoutDigest,
        /// Canonical digest recomputed from the supplied descriptors.
        actual: MaterialLayoutDigest,
    },
    /// A `@payload` annotation does not match any declared uniform field's name, offset, and size.
    #[error(
        "payload annotation `{name}` (offset {offset_bytes}, size {size_bytes}) does not match declared layout"
    )]
    PayloadFieldMismatch {
        /// Annotated payload field name.
        name: String,
        /// Annotated starting byte offset.
        offset_bytes: u32,
        /// Annotated field size in bytes.
        size_bytes: u32,
        /// Matching declared field's `(offset_bytes, size_bytes)`, if a field with `name` exists.
        declared: Option<(u32, u32)>,
    },
    /// A referenced four-byte word is outside all declared uniform ranges.
    #[error(
        "payload word at byte {offset_bytes} is undeclared (layout extent {declared_extent_bytes} bytes)"
    )]
    PayloadWordOutsideLayout {
        /// Byte offset of the first referenced word outside the declared ranges.
        offset_bytes: usize,
        /// Exclusive end of the last declared uniform, including any preceding gaps.
        declared_extent_bytes: usize,
    },
    /// The material is absent or the specified generation is stale.
    #[error(transparent)]
    Registration(#[from] MaterialRegistryError),
}

/// Verifies the descriptor digest, checks every `@payload` field annotation against the declared
/// uniform name, byte offset, and byte size, and confirms each reflected payload word belongs to a
/// declared uniform. Padding between fields and beyond the layout is excluded.
pub fn validate_shader_reflection_against_layout(
    descriptors: &[UniformDescriptor],
    expected_digest: MaterialLayoutDigest,
    reflection: &MaterialShaderReflection,
) -> Result<(), MaterialLayoutReflectionError> {
    let actual = MaterialLayoutDigest::from_uniforms(descriptors)?;
    if actual != expected_digest {
        return Err(MaterialLayoutReflectionError::DigestMismatch {
            expected: expected_digest,
            actual,
        });
    }

    let mut declared_words = 0_u16;
    let mut declared_extent_bytes = 0;
    for descriptor in descriptors {
        let range = UniformField::from_descriptor(descriptor).byte_range();
        declared_extent_bytes = declared_extent_bytes.max(range.end);
        for offset in range.step_by(4) {
            declared_words |= 1 << (offset / 4);
        }
    }
    for field in reflection.payload_fields() {
        let matched = descriptors
            .iter()
            .find(|descriptor| descriptor.name == field.name());
        match matched {
            Some(descriptor) => {
                let range = UniformField::from_descriptor(descriptor).byte_range();
                let expected_offset = descriptor.offset;
                let expected_size = range.len() as u32;
                if field.offset_bytes() != expected_offset || field.size_bytes() != expected_size {
                    return Err(MaterialLayoutReflectionError::PayloadFieldMismatch {
                        name: field.name().to_owned(),
                        offset_bytes: field.offset_bytes(),
                        size_bytes: field.size_bytes(),
                        declared: Some((expected_offset, expected_size)),
                    });
                }
            }
            None => {
                return Err(MaterialLayoutReflectionError::PayloadFieldMismatch {
                    name: field.name().to_owned(),
                    offset_bytes: field.offset_bytes(),
                    size_bytes: field.size_bytes(),
                    declared: None,
                });
            }
        }
    }
    let undeclared = reflection.payload_words_referenced() & !declared_words;
    if undeclared != 0 {
        return Err(MaterialLayoutReflectionError::PayloadWordOutsideLayout {
            offset_bytes: undeclared.trailing_zeros() as usize * 4,
            declared_extent_bytes,
        });
    }
    Ok(())
}

/// Identifies one registration, including across registry or renderer replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaterialGeneration(u64);

/// Proof that a generation matched the expected reflection layout at admission.
/// Check `MaterialRegistry::accepts` before publishing or using a retained lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialLease {
    id: MaterialId,
    generation: MaterialGeneration,
}

impl MaterialLease {
    /// Returns the renderer handle associated with this lease.
    pub fn id(self) -> MaterialId {
        self.id
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
/// Availability of a host-registered material.
pub enum MaterialResolution {
    /// The material is known but has no live renderer lease yet.
    Pending,
    /// The material is registered and available for rendering.
    Ready(MaterialLease),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[non_exhaustive]
/// An operation violated the material registry contract.
pub enum MaterialRegistryError {
    #[error("material zero is reserved for pending resources")]
    /// The renderer handle is reserved for the built-in material.
    ReservedId,
    #[error("material registration generations exhausted")]
    /// The material generation counter has reached its limit.
    GenerationExhausted,
    #[error("material ID is unregistered")]
    /// The registry has no active entry for this material.
    Unregistered,
    #[error("material registration generation is missing or stale")]
    /// The supplied lease belongs to a previous registration.
    GenerationMismatch,
    #[error("material reflection layout does not match the authored layout")]
    /// The supplied layout differs from the registered layout.
    LayoutMismatch,
    #[error("material source is not a compatible host path")]
    /// The source referent violates the material registry contract.
    InvalidSource,
}

#[derive(Debug)]
struct Registration {
    generation: MaterialGeneration,
    layout: MaterialLayoutDigest,
    paint_owner: Arc<()>,
}

/// Owns live material registrations. Replacing or retiring a registration revokes all of
/// its leases in the same mutation. Hosts pair registry mutations with resource publication.
#[derive(Debug, Default)]
pub struct MaterialRegistry {
    entries: HashMap<MaterialId, Registration>,
    revision: u64,
}

impl MaterialRegistry {
    /// Publishes a new generation for a live renderer ID and invalidates any prior generation.
    pub fn register(
        &mut self,
        id: MaterialId,
        layout: MaterialLayoutDigest,
    ) -> Result<MaterialGeneration, MaterialRegistryError> {
        if id == MaterialId(0) {
            return Err(MaterialRegistryError::ReservedId);
        }
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);
        let mut current = NEXT_GENERATION.load(Ordering::Relaxed);
        let generation = loop {
            let next = current
                .checked_add(1)
                .ok_or(MaterialRegistryError::GenerationExhausted)?;
            match NEXT_GENERATION.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(previous) => break MaterialGeneration(previous),
                Err(observed) => current = observed,
            }
        };
        self.entries.insert(
            id,
            Registration {
                generation,
                layout,
                paint_owner: Arc::new(()),
            },
        );
        self.revision = self.revision.wrapping_add(1);
        Ok(generation)
    }

    /// Removes only the specified live generation so a late teardown cannot revoke its successor.
    pub fn retire(&mut self, id: MaterialId, generation: MaterialGeneration) -> bool {
        if let Entry::Occupied(entry) = self.entries.entry(id)
            && entry.get().generation == generation
        {
            entry.remove();
            self.revision = self.revision.wrapping_add(1);
            return true;
        }
        false
    }

    /// Resolves a mount candidate against pinned host and descriptor metadata.
    pub fn resolve(
        &self,
        id: MaterialId,
        generation: Option<MaterialGeneration>,
        expected_layout: &MaterialLayoutDigest,
    ) -> Result<MaterialResolution, MaterialRegistryError> {
        if id == MaterialId(0) {
            return Ok(MaterialResolution::Pending);
        }
        let registration = self.registration(id, generation)?;
        if *expected_layout != registration.layout {
            return Err(MaterialRegistryError::LayoutMismatch);
        }
        Ok(MaterialResolution::Ready(MaterialLease {
            id,
            generation: registration.generation,
        }))
    }

    /// Checks a shader against the pinned layout of a live registration and returns its
    /// lease. This check leaves the registry revision and generation intact.
    pub fn validate_shader_reflection(
        &self,
        id: MaterialId,
        generation: MaterialGeneration,
        descriptors: &[UniformDescriptor],
        reflection: &MaterialShaderReflection,
    ) -> Result<MaterialLease, MaterialLayoutReflectionError> {
        let registration = self.registration(id, Some(generation))?;
        validate_shader_reflection_against_layout(
            descriptors,
            registration.layout.clone(),
            reflection,
        )?;
        Ok(MaterialLease { id, generation })
    }

    /// Rechecks a prepared or retained lease against the current host generation.
    pub fn accepts(&self, lease: MaterialLease) -> bool {
        self.check_generation(lease.id, lease.generation).is_ok()
    }

    /// Stamp for paint extracted against this registry. Discard a queued list when its stamp changes.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub(crate) fn check_generation(
        &self,
        id: MaterialId,
        generation: MaterialGeneration,
    ) -> Result<(), MaterialRegistryError> {
        self.registration(id, Some(generation)).map(|_| ())
    }

    pub(crate) fn paint_lease(&self, lease: MaterialLease) -> Option<MaterialPaintLease> {
        let entry = self.registration(lease.id, Some(lease.generation)).ok()?;
        Some(MaterialPaintLease::new(lease.id, &entry.paint_owner))
    }

    fn registration(
        &self,
        id: MaterialId,
        generation: Option<MaterialGeneration>,
    ) -> Result<&Registration, MaterialRegistryError> {
        let registration = self
            .entries
            .get(&id)
            .ok_or(MaterialRegistryError::Unregistered)?;
        if generation != Some(registration.generation) {
            return Err(MaterialRegistryError::GenerationMismatch);
        }
        Ok(registration)
    }
}

#[cfg(test)]
mod tests {
    use fret_render::{MaterialAdmissionPolicy, admit_material_wgsl};

    use crate::schema::{UniformSemantic, UniformType};

    use super::*;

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
        assert!(
            MaterialLayoutDigest::from_uniforms(&[field("bad", UniformType::Vec3, 4)]).is_err()
        );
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
        let wrong =
            MaterialLayoutDigest::from_uniforms(&[field("gain", UniformType::U32, 0)]).unwrap();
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
        let MaterialResolution::Ready(old_lease) =
            registry.resolve(id, Some(old), &layout).unwrap()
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
        let MaterialResolution::Ready(new_lease) =
            registry.resolve(id, Some(new), &layout).unwrap()
        else {
            panic!("expected ready replacement");
        };
        let mut other = MaterialRegistry::default();
        other.register(id, layout.clone()).unwrap();
        assert!(!other.accepts(new_lease));
        assert!(registry.retire(id, new));
        assert!(!registry.accepts(new_lease));
    }
}
