//! The authoring contracts the compiler reads from a custom-control catalog.

use std::{collections::BTreeSet, fmt, sync::Arc};

use crate::{
    CompilerDiagnostic, PackageFs,
    json::{self, JsonObject, JsonValue, take_optional, take_required},
};

/// Compile-time contracts exported by a host's custom controls.
#[derive(Clone, Debug, Default)]
pub struct ControlCatalog(
    Arc<[Control]>,
    [u8; 32],
    Vec<fret_loader::ControllerProtocol>,
);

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
    /// Registers a validated host wire protocol and invalidates dependent queries.
    pub fn register_protocol(
        &mut self,
        protocol: fret_loader::ControllerProtocol,
    ) -> Result<(), CatalogError> {
        if !protocol.is_valid()
            || self.2.iter().any(|p| {
                p.namespace() == protocol.namespace() && p.controller() == protocol.controller()
            })
        {
            return Err(CatalogError(
                "invalid or duplicate controller protocol".into(),
            ));
        }
        let mut bytes = self.1.to_vec();
        bytes.extend(protocol.protocol_hash().to_le_bytes());
        self.1 = crate::blake3_hash(&bytes);
        self.2.push(protocol);
        Ok(())
    }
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
        Ok(Self(controls.into(), digest, Vec::new()))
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

impl ControlCatalog {
    pub(crate) fn load(
        fs: &dyn PackageFs,
        root: &str,
        manifest: &crate::PackageManifest,
    ) -> Result<Self, CompilerDiagnostic> {
        let Some(controls) = &manifest.controls else {
            return Ok(Self::default());
        };
        let path = crate::model::resources::join_path(root, &controls.catalog);
        fs.source_text(&path)
            .ok_or_else(|| CatalogError("cannot read control catalog as UTF-8".into()))
            .and_then(|source| Self::from_json(&source))
            .map_err(|error| CompilerDiagnostic::error("E608", path, None, error.to_string()))
    }
}

impl PackageCatalogs {
    pub(crate) fn protocol(&self, path: &str) -> Option<&fret_loader::ControllerProtocol> {
        let (ns, name) = path.split_once("::")?;
        self.catalogs
            .get(self.root)?
            .2
            .iter()
            .find(|p| p.namespace() == ns && p.controller() == name)
    }
    pub(crate) fn compose(
        catalogs: Vec<ControlCatalog>,
        supplied: Option<&ControlCatalog>,
        tags: &[String],
    ) -> Self {
        let mut loaded = Self {
            manifest_root: catalogs[0].clone(),
            catalogs,
            root: 0,
            host_tags: BTreeSet::new(),
        };
        loaded.set_globals(supplied, tags);
        loaded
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

    #[cfg(test)]
    pub(crate) fn has_host_tag(&self, name: &str) -> bool {
        self.host_tags.contains(name)
    }
}

#[derive(Clone, Debug)]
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
}

fn parse_vec<T>(
    value: JsonValue,
    mut parse: impl FnMut(JsonValue) -> Result<T, json::Error>,
) -> Result<Vec<T>, json::Error> {
    let values = value.into_array()?;
    let mut out = Vec::with_capacity(values.len());
    for item in values {
        out.push(parse(item)?);
    }
    Ok(out)
}

fn parse_default_vec<T>(
    fields: &mut JsonObject,
    key: &str,
    parse: impl FnMut(JsonValue) -> Result<T, json::Error>,
) -> Result<Vec<T>, json::Error> {
    match fields.remove(key) {
        Some(value) => parse_vec(value, parse),
        None => Ok(Vec::new()),
    }
}

impl Control {
    fn from_json_value(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        let schema = take_required(&mut fields, "schema")?.into_u32()?;
        let package = take_required(&mut fields, "package")?.into_string()?;
        let key = take_required(&mut fields, "key")?.into_string()?;
        let positional = take_optional(&mut fields, "positional")
            .map(JsonValue::into_string)
            .transpose()?;
        let properties = parse_vec(
            take_required(&mut fields, "properties")?,
            Property::from_json,
        )?;
        let parts = parse_vec(take_required(&mut fields, "parts")?, Part::from_json)?;
        let events = parse_vec(take_required(&mut fields, "events")?, Event::from_json)?;
        let outputs = parse_vec(take_required(&mut fields, "outputs")?, Output::from_json)?;
        let variants = parse_vec(take_required(&mut fields, "variants")?, Variant::from_json)?;
        // Validate the complete descriptor on input, including runtime-only metadata.
        let _types = parse_vec(take_required(&mut fields, "types")?, validate_record)?;
        let _coercions = parse_default_vec(&mut fields, "property_coercions", validate_coercion)?;
        Ok(Self {
            schema,
            package,
            key,
            positional,
            properties,
            parts,
            events,
            outputs,
            variants,
        })
    }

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
        let control = Self::from_json_value(value)?;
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

#[derive(Clone, Debug)]
pub(crate) struct Property {
    pub(crate) key: String,
    pub(crate) ty: ValueType,
    pub(crate) aliases: Vec<String>,
    pub(crate) required: bool,
    pub(crate) modes: Vec<Mode>,
}

impl Property {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        Ok(Self {
            key: take_required(&mut fields, "key")?.into_string()?,
            ty: ValueType::from_object(&mut fields)?,
            aliases: parse_default_vec(&mut fields, "aliases", JsonValue::into_string)?,
            required: match fields.remove("required") {
                Some(v) => v.into_bool()?,
                None => false,
            },
            modes: parse_vec(take_required(&mut fields, "modes")?, Mode::from_json)?,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Fixed,
    Read,
    Write,
}

impl Mode {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        match value.into_string()?.as_str() {
            "fixed" => Ok(Self::Fixed),
            "read" => Ok(Self::Read),
            "write" => Ok(Self::Write),
            _ => Err(json::Error("unknown property mode".into())),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ValueType {
    pub(crate) kind: String,
    pub(crate) nullable: bool,
}

impl ValueType {
    fn from_object(fields: &mut JsonObject) -> Result<Self, json::Error> {
        Ok(Self {
            kind: take_required(fields, "type")?.into_string()?,
            nullable: take_required(fields, "nullable")?.into_bool()?,
        })
    }

    pub(crate) fn abi(&self) -> Option<u16> {
        use crate::sema::types::PrimitiveType;
        let ty = match self.kind.as_str() {
            "AssetRef<Icon>" => PrimitiveType::AssetIcon,
            "AssetRef<Image>" => PrimitiveType::AssetImage,
            "AssetRef<Cue>" => PrimitiveType::AssetCue,
            "AssetRef<Font>" => PrimitiveType::AssetFont,
            "AssetRef<Cursor>" => PrimitiveType::AssetCursor,
            name => PrimitiveType::from_name(name)?,
        };
        Some(
            ty.abi()
                | if self.nullable {
                    fret_loader::NULLABLE_TYPE_BIT
                } else {
                    0
                },
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Event {
    pub(crate) key: String,
    pub(crate) payload: Payload,
}

impl Event {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        Ok(Self {
            key: take_required(&mut fields, "key")?.into_string()?,
            payload: Payload::from_json(take_required(&mut fields, "payload")?)?,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) enum Payload {
    None {},
    Value(ValueType),
    Fields { fields: Vec<EventField> },
}

impl Payload {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        match take_required(&mut fields, "kind")?.into_string()?.as_str() {
            "none" => Ok(Self::None {}),
            "value" => Ok(Self::Value(ValueType::from_object(&mut fields)?)),
            "fields" => Ok(Self::Fields {
                fields: parse_vec(take_required(&mut fields, "fields")?, EventField::from_json)?,
            }),
            _ => Err(json::Error("unknown event payload kind".into())),
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct EventField {
    pub(crate) name: String,
    pub(crate) ty: ValueType,
}

impl EventField {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        Ok(Self {
            name: take_required(&mut fields, "name")?.into_string()?,
            ty: ValueType::from_object(&mut fields)?,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Output {
    pub(crate) key: String,
    pub(crate) kind: String,
    pub(crate) visibility: String,
    pub(crate) usage: String,
}

impl Output {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        Ok(Self {
            key: take_required(&mut fields, "key")?.into_string()?,
            kind: take_required(&mut fields, "type")?.into_string()?,
            visibility: take_required(&mut fields, "visibility")?.into_string()?,
            usage: take_required(&mut fields, "use")?.into_string()?,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Variant {
    pub(crate) id: String,
    pub(crate) cases: Vec<VariantCase>,
}

impl Variant {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        Ok(Self {
            id: take_required(&mut fields, "id")?.into_string()?,
            cases: parse_vec(take_required(&mut fields, "cases")?, VariantCase::from_json)?,
        })
    }
}

#[derive(Clone, Debug)]
pub(crate) struct VariantCase {
    pub(crate) name: String,
}

impl VariantCase {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        Ok(Self {
            name: take_required(&mut fields, "name")?.into_string()?,
        })
    }
}

fn validate_record(value: JsonValue) -> Result<(), json::Error> {
    let mut fields = value.into_object()?;
    let _ = take_required(&mut fields, "id")?.into_string()?;
    let _ = parse_vec(take_required(&mut fields, "fields")?, |field| {
        let mut f = field.into_object()?;
        let _ = take_required(&mut f, "key")?.into_string()?;
        let _ = ValueType::from_object(&mut f)?;
        Ok(())
    })?;
    Ok(())
}

fn validate_coercion(value: JsonValue) -> Result<(), json::Error> {
    let mut fields = value.into_object()?;
    let _ = take_required(&mut fields, "property")?.into_string()?;
    if let Some(runtime) = fields.remove("runtime") {
        let _ = runtime.into_string()?;
    }
    match take_required(&mut fields, "conversion")?
        .into_string()?
        .as_str()
    {
        "duration-to-ms" | "length-px-to-f64" => Ok(()),
        _ => Err(json::Error("unknown coercion conversion".into())),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Part {
    pub(crate) id: String,
    pub(crate) min: usize,
    pub(crate) max: Option<usize>,
    pub(crate) placement: Placement,
    pub(crate) required_when: Option<String>,
}

impl Part {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        let mut fields = value.into_object()?;
        let id = take_required(&mut fields, "id")?.into_string()?;
        let min = take_required(&mut fields, "min")?.into_usize()?;
        let max = take_optional(&mut fields, "max")
            .map(JsonValue::into_usize)
            .transpose()?;
        let placement = Placement::from_json(take_required(&mut fields, "placement")?)?;
        let _parent = take_optional(&mut fields, "parent")
            .map(JsonValue::into_string)
            .transpose()?;
        let required_when = take_optional(&mut fields, "required_when")
            .map(JsonValue::into_string)
            .transpose()?;
        let _pair = take_optional(&mut fields, "pair")
            .map(JsonValue::into_string)
            .transpose()?;
        Ok(Self {
            id,
            min,
            max,
            placement,
            required_when,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Placement {
    Root,
    Descendant,
    Child,
    DescendantOf,
    ChildOrChildOf,
}

impl Placement {
    fn from_json(value: JsonValue) -> Result<Self, json::Error> {
        match value.into_string()?.as_str() {
            "root" => Ok(Self::Root),
            "descendant" => Ok(Self::Descendant),
            "child" => Ok(Self::Child),
            "descendant-of" => Ok(Self::DescendantOf),
            "child-or-child-of" => Ok(Self::ChildOrChildOf),
            _ => Err(json::Error("unknown part placement".into())),
        }
    }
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
