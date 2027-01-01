//! Versioned pins for the engine's data-only authoring schema.

use serde::{Deserialize, Serialize};

use super::{
    DESCRIPTOR_SCHEMA, DescriptorCatalog, DescriptorError, PropertyEffect, StyleGroup,
    canonical_json as json, effective, property_aliases, sha256,
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Version and descriptor digest for an admitted tag.
pub struct TagPin {
    package: String,
    key: String,
    contract: u32,
    descriptor: String,
}

impl TagPin {
    /// Pins a package tag to a behavior revision and descriptor digest.
    pub const fn new(package: String, key: String, contract: u32, descriptor: String) -> Self {
        Self {
            package,
            key,
            contract,
            descriptor,
        }
    }

    /// Package owning the tag.
    pub const fn package(&self) -> &str {
        self.package.as_str()
    }

    /// Stable key of the tag within the package.
    pub const fn key(&self) -> &str {
        self.key.as_str()
    }

    /// Behavior contract revision.
    pub const fn contract(&self) -> u32 {
        self.contract
    }

    /// SHA-256 digest of the canonical tag descriptor JSON.
    pub const fn descriptor(&self) -> &str {
        self.descriptor.as_str()
    }

    /// Replaces the pinned [`contract`](Self::contract) value.
    #[must_use]
    pub const fn with_contract(mut self, contract: u32) -> Self {
        self.contract = contract;
        self
    }

    /// Replaces the pinned [`descriptor`](Self::descriptor) value.
    #[must_use]
    pub fn with_descriptor(mut self, descriptor: String) -> Self {
        self.descriptor = descriptor;
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// Compatibility pins for the engine and its linked authoring registries.
pub struct EngineSchemaManifest {
    descriptor_schema: u32,
    engine_contract: u32,
    tags: Vec<TagPin>,
    general_properties: String,
    intrinsics: String,
    codecs: String,
    directives: String,
    effects: String,
    capabilities: String,
    reflection: String,
}

/// Digests of registry snapshots supplied by the linking environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineRegistryPins {
    intrinsics: String,
    codecs: String,
    directives: String,
    capabilities: String,
    reflection: String,
}

impl EngineRegistryPins {
    /// Pins the intrinsic, codec, directive, capability, and reflection registries.
    pub const fn new(
        intrinsics: String,
        codecs: String,
        directives: String,
        capabilities: String,
        reflection: String,
    ) -> Self {
        Self {
            intrinsics,
            codecs,
            directives,
            capabilities,
            reflection,
        }
    }

    /// Digest of the expression intrinsic registry.
    pub const fn intrinsics(&self) -> &str {
        self.intrinsics.as_str()
    }

    /// Digest of the registered wire codecs.
    pub const fn codecs(&self) -> &str {
        self.codecs.as_str()
    }

    /// Digest of the authored directive registry.
    pub const fn directives(&self) -> &str {
        self.directives.as_str()
    }

    /// Digest of the host capability registry.
    pub const fn capabilities(&self) -> &str {
        self.capabilities.as_str()
    }

    /// Digest of the reflection registry.
    pub const fn reflection(&self) -> &str {
        self.reflection.as_str()
    }

    /// Replaces the pinned [`intrinsics`](Self::intrinsics) value.
    #[must_use]
    pub fn with_intrinsics(mut self, intrinsics: String) -> Self {
        self.intrinsics = intrinsics;
        self
    }

    /// Replaces the pinned [`codecs`](Self::codecs) value.
    #[must_use]
    pub fn with_codecs(mut self, codecs: String) -> Self {
        self.codecs = codecs;
        self
    }

    /// Replaces the pinned [`directives`](Self::directives) value.
    #[must_use]
    pub fn with_directives(mut self, directives: String) -> Self {
        self.directives = directives;
        self
    }

    /// Replaces the pinned [`capabilities`](Self::capabilities) value.
    #[must_use]
    pub fn with_capabilities(mut self, capabilities: String) -> Self {
        self.capabilities = capabilities;
        self
    }

    /// Replaces the pinned [`reflection`](Self::reflection) value.
    #[must_use]
    pub fn with_reflection(mut self, reflection: String) -> Self {
        self.reflection = reflection;
        self
    }
}

impl EngineSchemaManifest {
    /// Assembles the supplied pins without validation. Use [`Self::validate`] before admission.
    pub fn new(
        descriptor_schema: u32,
        engine_contract: u32,
        tags: Vec<TagPin>,
        general_properties: String,
        effects: String,
        pins: EngineRegistryPins,
    ) -> Self {
        let EngineRegistryPins {
            intrinsics,
            codecs,
            directives,
            capabilities,
            reflection,
        } = pins;
        Self {
            descriptor_schema,
            engine_contract,
            tags,
            general_properties,
            intrinsics,
            codecs,
            directives,
            effects,
            capabilities,
            reflection,
        }
    }

    /// Revision of the JSON tag descriptor format.
    pub const fn descriptor_schema(&self) -> u32 {
        self.descriptor_schema
    }

    /// Revision used by the engine to identify its runtime contract.
    pub const fn engine_contract(&self) -> u32 {
        self.engine_contract
    }

    /// Pinned tag behaviors in canonical order.
    pub const fn tags(&self) -> &[TagPin] {
        self.tags.as_slice()
    }

    /// Digest of the common property registry.
    pub const fn general_properties(&self) -> &str {
        self.general_properties.as_str()
    }

    /// Digest of the expression intrinsic registry.
    pub const fn intrinsics(&self) -> &str {
        self.intrinsics.as_str()
    }

    /// Digest of the registered wire codecs.
    pub const fn codecs(&self) -> &str {
        self.codecs.as_str()
    }

    /// Digest of the authored directive registry.
    pub const fn directives(&self) -> &str {
        self.directives.as_str()
    }

    /// Digest of the declared property effects.
    pub const fn effects(&self) -> &str {
        self.effects.as_str()
    }

    /// Digest of the host capability registry.
    pub const fn capabilities(&self) -> &str {
        self.capabilities.as_str()
    }

    /// Digest of the reflection registry.
    pub const fn reflection(&self) -> &str {
        self.reflection.as_str()
    }

    /// Copies the linked registry pins for rebuilding a manifest against a new catalog.
    pub fn registry_pins(&self) -> EngineRegistryPins {
        EngineRegistryPins::new(
            self.intrinsics.clone(),
            self.codecs.clone(),
            self.directives.clone(),
            self.capabilities.clone(),
            self.reflection.clone(),
        )
    }

    /// Replaces the common property registry digest.
    #[must_use]
    pub fn with_general_properties(mut self, digest: String) -> Self {
        self.general_properties = digest;
        self
    }

    /// Replaces the ordered tag pins.
    #[must_use]
    pub fn with_tags(mut self, tags: Vec<TagPin>) -> Self {
        self.tags = tags;
        self
    }

    /// Replaces the engine contract revision.
    #[must_use]
    pub const fn with_engine_contract(mut self, engine_contract: u32) -> Self {
        self.engine_contract = engine_contract;
        self
    }

    /// Builds a pinned manifest from a tag catalog and host registry digests.
    pub fn from_catalog(
        engine_contract: u32,
        catalog: &DescriptorCatalog,
        pins: EngineRegistryPins,
    ) -> Result<Self, DescriptorError> {
        let mut tags: Vec<_> = catalog
            .iter()
            .map(|tag| {
                Ok(TagPin::new(
                    tag.package.clone(),
                    tag.key.clone(),
                    tag.contract,
                    tag.try_digest()?,
                ))
            })
            .collect::<Result<_, DescriptorError>>()?;
        tags.sort_unstable_by(pin_order);
        let manifest = Self::new(
            DESCRIPTOR_SCHEMA,
            engine_contract,
            tags,
            general_properties_digest()?,
            property_effects_digest()?,
            pins,
        );
        manifest.validate()?;
        Ok(manifest)
    }

    /// Parses a manifest from strict JSON and checks canonical stability.
    pub fn from_json(source: &str) -> Result<Self, DescriptorError> {
        let value = json::parse_descriptor_json(source)
            .map_err(|error| DescriptorError::new(error.to_string()))?;
        let manifest =
            Self::deserialize(value).map_err(|error| DescriptorError::new(error.to_string()))?;
        manifest.validate()?;
        let round_trip = json::parse_descriptor_json(&manifest.try_canonical_json()?)
            .and_then(Self::deserialize)
            .map_err(|error| DescriptorError::new(error.to_string()))?;
        if manifest != round_trip {
            return Err(DescriptorError::new(
                "typed manifest changes under JCS canonicalization".into(),
            ));
        }
        Ok(manifest)
    }

    /// Validates the revision, digest spellings, and tag pin order.
    pub fn validate(&self) -> Result<(), DescriptorError> {
        if self.descriptor_schema != DESCRIPTOR_SCHEMA {
            return Err(DescriptorError::new(
                "unknown manifest descriptor schema".into(),
            ));
        }
        if !self
            .tags
            .windows(2)
            .all(|pins| pin_order(&pins[0], &pins[1]).is_lt())
        {
            return Err(DescriptorError::new(
                "manifest tag pins must be ordered and unique".into(),
            ));
        }
        if !self.tags.iter().all(|tag| {
            !tag.package.is_empty() && !tag.key.is_empty() && valid_digest(&tag.descriptor)
        }) || ![
            &self.general_properties,
            &self.intrinsics,
            &self.codecs,
            &self.directives,
            &self.effects,
            &self.capabilities,
            &self.reflection,
        ]
        .into_iter()
        .all(|digest| valid_digest(digest))
        {
            return Err(DescriptorError::new(
                "invalid manifest registry or tag pin".into(),
            ));
        }
        Ok(())
    }

    /// Serializes the manifest using canonical JSON.
    pub fn try_canonical_json(&self) -> Result<String, DescriptorError> {
        canonical_json(self)
    }

    /// Returns the SHA-256 digest of the canonical manifest.
    pub fn try_digest(&self) -> Result<String, DescriptorError> {
        Ok(sha256::digest(self.try_canonical_json()?.as_bytes()))
    }
}

fn pin_order(left: &TagPin, right: &TagPin) -> std::cmp::Ordering {
    json::compare_keys(&left.package, &right.package)
        .then_with(|| json::compare_keys(&left.key, &right.key))
}

fn valid_digest(digest: &str) -> bool {
    digest.len() == 64
        && digest
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Returns the digest of the effective common property and style groups.
pub fn general_properties_digest() -> Result<String, DescriptorError> {
    #[derive(Serialize)]
    struct Property {
        id: &'static str,
        kind: String,
        spellings: Vec<&'static str>,
    }
    #[derive(Serialize)]
    struct Group {
        id: &'static str,
        source: &'static str,
        properties: Vec<&'static str>,
    }
    #[derive(Serialize)]
    struct Registry {
        properties: Vec<Property>,
        groups: Vec<Group>,
    }
    let mut common: Vec<_> = effective::common_properties("").collect();
    common.sort_unstable_by_key(|property| property.name);
    let properties = common
        .iter()
        .map(|property| {
            let mut spellings: Vec<_> = property_aliases("", property.name).collect();
            spellings.push(property.name);
            spellings.sort_unstable();
            Property {
                id: property.name,
                kind: format!("{:?}", property.kind),
                spellings,
            }
        })
        .collect();
    let groups = StyleGroup::ALL
        .into_iter()
        .map(|group| Group {
            id: group.id(),
            source: group.source_name(),
            properties: common
                .iter()
                .filter_map(|property| {
                    effective::property_effects("", property.name)
                        .1
                        .contains(&group)
                        .then_some(property.name)
                })
                .collect(),
        })
        .collect();
    Ok(sha256::digest(
        canonical_json(&Registry { properties, groups })?.as_bytes(),
    ))
}

/// Returns the digest of the effective property-to-effect mappings.
pub fn property_effects_digest() -> Result<String, DescriptorError> {
    use PropertyEffect::*;
    #[derive(Serialize)]
    struct Group {
        id: &'static str,
        allowed_effects: &'static [PropertyEffect],
    }
    #[derive(Serialize)]
    struct Property {
        id: &'static str,
        effects: &'static [PropertyEffect],
    }
    #[derive(Serialize)]
    struct Snapshot {
        effects: Vec<Effect>,
        properties: Vec<Property>,
        groups: Vec<Group>,
    }
    #[derive(Serialize)]
    struct Effect {
        id: PropertyEffect,
        semantics: &'static str,
    }
    let effects = [
        (A11y, "accessible projection"),
        (Control, "controller state or policy"),
        (Hit, "input eligibility, hit geometry or ordering"),
        (Identity, "retained identity or ownership"),
        (Layout, "box layout or intrinsic measurement"),
        (Match, "selector membership"),
        (Paint, "paint or compositing"),
        (Privacy, "privacy boundary"),
    ]
    .into_iter()
    .map(|(id, semantics)| Effect { id, semantics })
    .collect();
    let mut properties: Vec<_> = effective::common_properties("")
        .map(|property| Property {
            id: property.name,
            effects: effective::property_effects("", property.name).0,
        })
        .collect();
    properties.sort_unstable_by_key(|property| property.id);
    let groups = StyleGroup::ALL
        .into_iter()
        .map(|group| Group {
            id: group.id(),
            allowed_effects: group.allowed_effects(),
        })
        .collect();
    Ok(sha256::digest(
        canonical_json(&Snapshot {
            effects,
            properties,
            groups,
        })?
        .as_bytes(),
    ))
}

fn canonical_json(value: &impl Serialize) -> Result<String, DescriptorError> {
    json::try_to_string(value).map_err(|error| DescriptorError::new(error.to_string()))
}
