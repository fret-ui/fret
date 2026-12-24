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
