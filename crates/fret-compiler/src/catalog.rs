//! The authoring contracts the compiler reads from a custom-control catalog.

use std::{collections::BTreeSet, fmt, sync::Arc};

use serde::Deserialize;

use crate::{
    CompilerDiagnostic, PackageFs,
    json::{self, JsonValue},
};

/// Compile-time contracts exported by a host's custom controls.
#[derive(Clone, Debug, Default)]
pub struct ControlCatalog(Arc<[Control]>, [u8; 32]);

/// A malformed or ambiguous compiler control catalog.
#[derive(Debug)]
pub struct CatalogError(String);

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for CatalogError {}

impl serde::de::Error for CatalogError {
    fn custom<T: fmt::Display>(message: T) -> Self {
        Self(message.to_string())
    }
}

impl From<json::Error> for CatalogError {
    fn from(error: json::Error) -> Self {
        Self(error.0)
    }
}

impl ControlCatalog {
    pub(crate) fn digest(&self) -> [u8; 32] {
        self.1
    }
    /// Reads a descriptor, a descriptor array, or a catalog keyed by `package::key`.
    /// An envelope can wrap the array or map, and entries can be wrapped with a digest.
    /// The compiler projects the fields used in source checking. Authoring tools can
    /// additionally validate digest pins and the host's complete registration metadata.
    pub fn from_json(source: &str) -> Result<Self, CatalogError> {
        if source.len() > 8 * 1024 * 1024 {
            return Err(CatalogError(
                "control catalog exceeds the 8 MiB source limit".into(),
            ));
        }
        let mut value = json::parse(source)?;
        if let JsonValue::Object(fields) = &mut value
            && let Some(entries) = fields.remove("descriptors")
        {
            if !matches!(fields.remove("schema"), Some(JsonValue::Integer(1))) || !fields.is_empty()
            {
                return Err(CatalogError("invalid control catalog envelope".into()));
            }
            value = entries;
        }
        let controls: Vec<_> = match value {
            JsonValue::Array(entries) => entries
                .into_iter()
                .map(|value| Control::read(None, value))
                .collect::<Result<_, _>>()?,
            JsonValue::Object(fields)
                if !fields.contains_key("schema") && !fields.contains_key("descriptor") =>
            {
                fields
                    .into_iter()
                    .map(|(key, value)| Control::read(Some(&key), value))
                    .collect::<Result<_, _>>()?
            }
            value => vec![Control::read(None, value)?],
        };
        let mut names = BTreeSet::new();
        for control in &controls {
            if !names.insert(controller_key(&control.key)) {
                return Err(CatalogError(format!("ambiguous control `{}`", control.key)));
            }
        }
        let digest = crate::blake3_hash(source.as_bytes());
        Ok(Self(controls.into(), digest))
    }
}

/// Normalizes the name used to match `wraps headless::*` with a registration.
/// Bare catalog tags use their exact authored spelling.
pub fn controller_key(name: &str) -> String {
    let name = if name == "base_button" {
        "button"
    } else {
        name
    };
    name.chars()
        .filter(|character| !matches!(character, '_' | '-'))
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

pub(crate) fn wrapper_declares_tag(wrapper: &str, tag: &str) -> bool {
    let Some((namespace, controller)) = wrapper.rsplit_once("::") else {
        return false;
    };
    if let Some((package, key)) = tag.rsplit_once("::") {
        return namespace == package && controller_key(controller) == controller_key(key);
    }
    let key = controller_key(tag);
    key == controller_key(controller)
        || namespace != "headless" && key == controller_key(&wrapper.replace("::", "_"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ControlId(usize, usize);

#[derive(Clone)]
pub(crate) struct PackageCatalogs {
    manifest_root: ControlCatalog,
    catalogs: Vec<ControlCatalog>,
    root: usize,
    host_tags: BTreeSet<String>,
}

impl PackageCatalogs {
    pub(crate) fn load_packages(
        fs: &dyn PackageFs,
        packages: &[(String, Option<Arc<crate::PackageManifest>>)],
        root: usize,
        supplied: Option<&ControlCatalog>,
        host_tags: &[String],
    ) -> (Self, Vec<CompilerDiagnostic>) {
        let mut diagnostics = Vec::new();
        let catalogs = packages
            .iter()
            .enumerate()
            .map(|(index, (package_root, manifest))| {
                let Some(controls) = manifest
                    .as_ref()
                    .and_then(|manifest| manifest.controls.as_ref())
                else {
                    return ControlCatalog::default();
                };
                let path = if package_root.is_empty() {
                    controls.catalog.clone()
                } else {
                    format!(
                        "{}/{}",
                        package_root.trim_end_matches('/'),
                        controls.catalog
                    )
                };
                let catalog = fs
                    .source_text(&path)
                    .ok_or_else(|| CatalogError("cannot read control catalog as UTF-8".into()))
                    .and_then(|source| ControlCatalog::from_json(&source));
                catalog.unwrap_or_else(|error| {
                    if index == root && supplied.is_some() {
                        return ControlCatalog::default();
                    }
                    diagnostics.push(CompilerDiagnostic::error(
                        "E608",
                        path,
                        None,
                        error.to_string(),
                    ));
                    ControlCatalog::default()
                })
            })
            .collect();
        let mut loaded = Self {
            catalogs,
            root,
            manifest_root: ControlCatalog::default(),
            host_tags: BTreeSet::new(),
        };
        loaded.manifest_root = loaded.catalogs.get(root).cloned().unwrap_or_default();
        loaded.set_globals(supplied, host_tags);
        (loaded, diagnostics)
    }

    pub(crate) fn set_globals(&mut self, supplied: Option<&ControlCatalog>, tags: &[String]) {
        if let Some(root) = self.catalogs.get_mut(self.root) {
            *root = supplied.unwrap_or(&self.manifest_root).clone();
        }
        self.host_tags = tags.iter().cloned().collect();
    }

    pub(crate) fn resolve_wrapper(&self, package: usize, wrapper: &str) -> Option<&Control> {
        self.get(self.find(package, |control| {
            wrapper_declares_tag(wrapper, &control.key)
        })?)
    }

    pub(crate) fn resolve_tag(&self, package: usize, name: &str) -> Option<ControlId> {
        let qualified = name.split_once("::");
        self.find(package, |control| {
            if let Some((package, key)) = qualified {
                control.package == package && control.key == key
            } else {
                control.key == name
            }
        })
    }

    fn find(&self, package: usize, matches: impl Fn(&Control) -> bool) -> Option<ControlId> {
        let [local, root] = [package, self.root];
        std::iter::once(local)
            .chain((root != local).then_some(root))
            .find_map(|index| {
                self.catalogs
                    .get(index)?
                    .0
                    .iter()
                    .position(&matches)
                    .map(|control| ControlId(index, control))
            })
    }

    pub(crate) fn get(&self, id: ControlId) -> Option<&Control> {
        self.catalogs.get(id.0)?.0.get(id.1)
    }

    pub(crate) fn root_manifest_digest(&self) -> Option<[u8; 32]> {
        (!self.manifest_root.0.is_empty()).then_some(self.manifest_root.1)
    }

    pub(crate) fn own_digest(&self, package: usize) -> [u8; 32] {
        self.catalogs.get(package).map_or([0; 32], |c| c.1)
    }

    #[cfg(test)]
    pub(crate) fn has_host_tag(&self, name: &str) -> bool {
        self.host_tags.contains(name)
    }

    pub(crate) fn fingerprint_for(&self, package: usize) -> [u8; 32] {
        let mut hasher = crate::Blake3Hasher::new();
        hasher.update(b"fret-catalog-fp-v1");
        if let Some(local) = self.catalogs.get(package) {
            hasher.update(&local.1);
        }
        if package != self.root
            && let Some(root) = self.catalogs.get(self.root)
        {
            hasher.update(&root.1);
        }
        hasher.update(&(self.host_tags.len() as u64).to_le_bytes());
        for tag in &self.host_tags {
            hasher.update(&(tag.len() as u64).to_le_bytes());
            hasher.update(tag.as_bytes());
        }
        hasher.finalize()
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Control {
    schema: u32,
    pub(crate) package: String,
    pub(crate) key: String,
    pub(crate) positional: Option<String>,
    pub(crate) properties: Vec<Property>,
    pub(crate) parts: Vec<Part>,
    pub(crate) events: Vec<Event>,
    pub(crate) outputs: Vec<Output>,
    pub(crate) variants: Vec<Variant>,
    // Validate the complete descriptor on input, including runtime-only metadata.
    #[serde(rename = "types")]
    _types: Vec<Record>,
    #[serde(default, rename = "property_coercions")]
    _property_coercions: Vec<Coercion>,
}

impl Control {
    fn read(key: Option<&str>, mut value: JsonValue) -> Result<Self, CatalogError> {
        if let JsonValue::Object(fields) = &mut value
            && let Some(descriptor) = fields.remove("descriptor")
        {
            if !matches!(fields.remove("digest"), Some(JsonValue::String(_))) || !fields.is_empty()
            {
                return Err(CatalogError("invalid pinned control descriptor".into()));
            }
            value = descriptor;
        }
        let control = Self::deserialize(value)?;
        if control.schema != 1 || control.key.is_empty() || control.package.is_empty() {
            return Err(CatalogError(
                "invalid control descriptor identity or schema".into(),
            ));
        }
        if key.is_some_and(|key| key != format!("{}::{}", control.package, control.key)) {
            return Err(CatalogError(
                "catalog key does not match the control descriptor".into(),
            ));
        }
        let mut names = BTreeSet::new();
        if control.properties.iter().any(|property| {
            std::iter::once(&property.key)
                .chain(&property.aliases)
                .any(|key| !names.insert(source_key(key)))
        }) {
            return Err(CatalogError(format!(
                "ambiguous property on `{}`",
                control.key
            )));
        }
        Ok(control)
    }

    pub(crate) fn property(&self, name: &str) -> Option<&Property> {
        self.properties.iter().find(|property| {
            std::iter::once(&property.key)
                .chain(&property.aliases)
                .any(|key| source_key(key) == name)
        })
    }
}

pub(crate) fn source_key(name: &str) -> String {
    name.replace('-', "_")
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Property {
    pub(crate) key: String,
    #[serde(flatten)]
    pub(crate) ty: ValueType,
    #[serde(default)]
    pub(crate) aliases: Vec<String>,
    #[serde(default)]
    pub(crate) required: bool,
    pub(crate) modes: Vec<Mode>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Mode {
    Fixed,
    Read,
    Write,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct ValueType {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) nullable: bool,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Event {
    pub(crate) key: String,
    pub(crate) payload: Payload,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(crate) enum Payload {
    None {},
    Value(ValueType),
    Fields { fields: Vec<EventField> },
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct EventField {
    pub(crate) name: String,
    #[serde(flatten)]
    pub(crate) ty: ValueType,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Output {
    pub(crate) key: String,
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) visibility: String,
    #[serde(rename = "use")]
    pub(crate) usage: String,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Variant {
    pub(crate) id: String,
    pub(crate) cases: Vec<VariantCase>,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct VariantCase {
    pub(crate) name: String,
}

#[derive(Clone, Debug, Deserialize)]
struct Record {
    #[serde(rename = "id")]
    _id: String,
    #[serde(rename = "fields")]
    _fields: Vec<RecordField>,
}

#[derive(Clone, Debug, Deserialize)]
struct RecordField {
    #[serde(rename = "key")]
    _key: String,
    #[serde(flatten)]
    _ty: ValueType,
}

#[derive(Clone, Debug, Deserialize)]
struct Coercion {
    #[serde(rename = "property")]
    _property: String,
    #[serde(default, rename = "runtime")]
    _runtime: String,
    #[serde(rename = "conversion")]
    _conversion: Conversion,
}

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Conversion {
    DurationToMs,
    LengthPxToF64,
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Part {
    pub(crate) id: String,
    pub(crate) min: usize,
    pub(crate) max: Option<usize>,
    pub(crate) placement: Placement,
    #[serde(rename = "parent")]
    _parent: Option<String>,
    pub(crate) required_when: Option<String>,
    #[serde(rename = "pair")]
    _pair: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Placement {
    Root,
    Descendant,
    Child,
    DescendantOf,
    ChildOrChildOf,
}

impl Payload {
    pub(crate) fn fields(&self) -> Vec<(Option<&str>, &ValueType)> {
        match self {
            Self::None {} => Vec::new(),
            Self::Value(t) => vec![(None, t)],
            Self::Fields { fields } => fields
                .iter()
                .map(|f| (Some(f.name.as_str()), &f.ty))
                .collect(),
        }
    }
}
