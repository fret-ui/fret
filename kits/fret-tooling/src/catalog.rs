//! Validated, data-only tag registration and Fret name lookup.

mod project;

pub(crate) use project::controller_key as runtime_controller_key;
pub use project::{
    CONTROL_CATALOG_SUFFIX, ProjectCatalog, ProjectCatalogError, discover_project_manifest,
};

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

use fret_compiler::contract::native_property_allowed;
pub use fret_compiler::contract::{
    AuthoringSchema, CAP_A11Y, CAP_LAYOUT, CAP_MOTION, CAP_PAINT, CAP_TYPOGRAPHY, QueryRoot,
};
use fret_data::schema::{
    BUILTIN_TAGS, BindingMode, DESCRIPTOR_SCHEMA, DescriptorCatalog, DescriptorError, OutputUse,
    Placement, PortDescriptor, PortPhase, PropertyDescriptor, PropertyEffect, PublicCardinality,
    TagDescriptor, TagSpec, canonical_property,
};
use serde::de::IgnoredAny;

const STANDARD_PACKAGES: &[&str] = &[
    "fret-base",
    "fret-data",
    "fret-datetime",
    "fret-devtools",
    "fret-game",
    "fret-graph",
    "fret-grid",
    "fret-inspector",
    "fret-table",
    "fret-timeline",
];

/// Projects the standard controls and primitive Fret tags into owned descriptors.
pub fn standard_descriptor_catalog() -> DescriptorCatalog {
    standard_catalog().clone()
}

pub(super) fn standard_catalog() -> &'static DescriptorCatalog {
    ProjectCatalog::standard().descriptors()
}

fn build_standard_catalog(tags: &[TagSpec]) -> DescriptorCatalog {
    let mut catalog = DescriptorCatalog::default();
    for spec in tags {
        let descriptor = try_authoring_descriptor(spec).expect("valid standard tag projection");
        register_standard(&mut catalog, descriptor);
    }
    for spec in BUILTIN_TAGS {
        if let Some(descriptor) = builtin_authoring_descriptor(spec) {
            register_standard(&mut catalog, descriptor);
        }
    }
    for &(key, _) in AuthoringSchema::ELEMENT_PROPERTIES {
        if catalog.get("fret-data", key).is_none() {
            let descriptor = TagSpec::new(key, &[])
                .try_descriptor("fret-data", 1, &format!("fret-data.{key}"))
                .unwrap();
            register_standard(&mut catalog, descriptor);
        }
    }
    catalog
}

pub(super) fn try_authoring_descriptor(spec: &TagSpec) -> Result<TagDescriptor, DescriptorError> {
    if let Some(descriptor) = spec.try_authoring_descriptor()? {
        return Ok(descriptor);
    }
    let package = match spec.tag {
        "data_grid" => "fret-grid",
        "data_table" => "fret-table",
        "devtools_panel" | "devtools_element" => "fret-devtools",
        _ => "fret-inspector",
    };
    spec.try_descriptor(package, 1, &format!("{package}.{}", spec.tag))
}

pub(super) fn builtin_authoring_descriptor(spec: &TagSpec) -> Option<TagDescriptor> {
    let key = match spec.tag {
        "render-slot" => "render_slot",
        name if name.contains('-') => return None,
        key => key,
    };
    let mut descriptor = spec
        .try_descriptor("fret-data", 1, &format!("fret-data.{key}"))
        .unwrap();
    descriptor.key = key.into();
    Some(descriptor)
}

fn register_standard(catalog: &mut DescriptorCatalog, descriptor: TagDescriptor) {
    let id = format!("{}::{}", descriptor.package, descriptor.key);
    validate_descriptor(&descriptor)
        .and_then(|_| catalog.register(descriptor))
        .unwrap_or_else(|error| panic!("invalid standard tag {id}: {error}"));
}

/// Merge catalogs in input order, rejecting repeated stable IDs, even when the bytes agree.
pub fn merge_descriptor_catalogs<'a>(
    catalogs: impl IntoIterator<Item = &'a DescriptorCatalog>,
) -> Result<DescriptorCatalog, DescriptorError> {
    let mut merged = DescriptorCatalog::default();
    for descriptor in catalogs.into_iter().flat_map(DescriptorCatalog::iter) {
        validate_descriptor(descriptor)?;
        merged.register(descriptor.clone())?;
    }
    Ok(merged)
}

/// Load a descriptor, an array, or an object keyed by `package::key`.
/// A catalog can also wrap an array or map in `{"schema":1,"descriptors":...}`. Each entry can be
/// wrapped in `{"descriptor":{...},"digest":"..."}` to pin its canonical digest.
pub fn load_descriptor_catalog_json(source: &str) -> Result<DescriptorCatalog, DescriptorError> {
    let mut catalog = DescriptorCatalog::default();
    let source = trim_json_start(source);
    if source.starts_with('[') {
        read_catalog_entries(&mut catalog, source)?;
        return Ok(catalog);
    }
    let mut members = object_members(source)?;
    if let Some(descriptors) = members.remove("descriptors") {
        let schema = members
            .remove("schema")
            .ok_or_else(|| invalid("missing catalog schema"))?;
        if json::<u32>(schema)? != DESCRIPTOR_SCHEMA || !members.is_empty() {
            return Err(invalid("invalid catalog envelope or schema"));
        }
        read_catalog_entries(&mut catalog, descriptors)?;
    } else if members
        .keys()
        .any(|key| matches!(key.as_str(), "schema" | "descriptor" | "digest"))
    {
        register_external(&mut catalog, None, source)?;
    } else {
        for (key, value) in members {
            register_external(&mut catalog, Some(&key), value)?;
        }
    }
    Ok(catalog)
}

fn read_catalog_entries(
    catalog: &mut DescriptorCatalog,
    source: &str,
) -> Result<(), DescriptorError> {
    if trim_json_start(source).starts_with('[') {
        read_entries(source, false, |_, value| {
            register_external(catalog, None, value)
        })
    } else {
        for (key, value) in object_members(source)? {
            register_external(catalog, Some(&key), value)?;
        }
        Ok(())
    }
}

fn register_external(
    catalog: &mut DescriptorCatalog,
    map_key: Option<&str>,
    source: &str,
) -> Result<(), DescriptorError> {
    let mut members = object_members(source)?;
    let descriptor = if let Some(descriptor_source) = members.remove("descriptor") {
        let digest = members
            .remove("digest")
            .ok_or_else(|| invalid("missing descriptor digest"))?;
        if !members.is_empty() {
            return Err(invalid("unknown pinned descriptor member"));
        }
        let descriptor = read_descriptor(descriptor_source)?;
        if json::<String>(digest)? != descriptor.try_digest()? {
            return Err(invalid("descriptor digest mismatch"));
        }
        descriptor
    } else {
        read_descriptor(source)?
    };
    if let Some(key) = map_key
        && key != format!("{}::{}", descriptor.package, descriptor.key)
    {
        return Err(invalid("catalog key does not match descriptor identity"));
    }
    validate_descriptor(&descriptor)?;
    catalog.register(descriptor)
}

fn read_descriptor(source: &str) -> Result<TagDescriptor, DescriptorError> {
    let descriptor = TagDescriptor::from_json(source)?;
    let members = object_members(source)?;
    if !members.contains_key("active_descendant") {
        return Err(invalid("missing active_descendant"));
    }
    for (table, optional) in [
        ("properties", &["port", "codec"][..]),
        ("ports", &["default", "request"][..]),
        (
            "parts",
            &["key", "pair", "parent", "required_when", "max"][..],
        ),
        ("events", &["codec"][..]),
    ] {
        read_entries(members[table], false, |_, row| {
            let mut row = object_members(row)?;
            if table == "events" {
                row = object_members(row["payload"])?;
            }
            if let Some(key) = optional.iter().find(|key| row.get(**key) == Some(&"null")) {
                return Err(invalid(format!("omit absent `{key}` in `{table}`")));
            }
            Ok(())
        })?;
    }
    Ok(descriptor)
}

pub(super) fn validate_descriptor(descriptor: &TagDescriptor) -> Result<Vec<u32>, DescriptorError> {
    let key = &descriptor.key;
    let valid_tag = if key.as_bytes().first().is_some_and(u8::is_ascii_uppercase) {
        key.bytes().all(|byte| byte.is_ascii_alphanumeric())
    } else {
        valid_delimited_key(key, '_')
            && !matches!(
                key.as_str(),
                "let"
                    | "if"
                    | "else"
                    | "match"
                    | "for"
                    | "in"
                    | "when"
                    | "as"
                    | "part"
                    | "export"
                    | "override"
                    | "slot"
                    | "fill"
                    | "provide"
                    | "consume"
                    | "on"
                    | "set"
                    | "emit"
                    | "command_context"
                    | "true"
                    | "false"
                    | "null"
            )
    };
    if !valid_tag {
        return Err(invalid(format!("invalid Fret tag key `{key}`")));
    }
    let keys = descriptor
        .properties
        .iter()
        .flat_map(|property| {
            std::iter::once(property.key.as_str())
                .chain(property.aliases.iter().map(String::as_str))
        })
        .chain(descriptor.parts.iter().map(|part| part.id.as_str()))
        .chain(descriptor.outputs.iter().map(|output| output.key.as_str()))
        .chain(descriptor.public_parts.iter().map(|part| part.key.as_str()))
        .chain(
            descriptor
                .directives
                .iter()
                .map(|directive| directive.key.as_str()),
        );
    for key in keys {
        // Runtime descriptors carry some hyphenated keys. Their v1 source
        // spelling uses underscores, including multiword properties and parts.
        if !valid_delimited_key(&key.replace('-', "_"), '_') {
            return Err(invalid(format!("invalid Fret surface key `{key}`")));
        }
    }
    for output in &descriptor.outputs {
        if output.usage == OutputUse::PresenceBit && output.kind != "Bool" {
            return Err(invalid(format!(
                "presence-bit output `{}` requires Bool",
                output.key
            )));
        }
    }

    let parts: BTreeMap<_, _> = descriptor
        .parts
        .iter()
        .enumerate()
        .map(|(index, part)| (part.id.as_str(), index))
        .collect();
    if descriptor
        .parts
        .iter()
        .filter(|part| part.placement == Placement::Root)
        .count()
        > 1
        || descriptor.parts.iter().any(|part| {
            if part.placement == Placement::Root {
                part.min > 1 || part.max.is_some_and(|max| max > 1)
            } else {
                part.id == "root"
            }
        })
    {
        return Err(invalid("invalid root part cardinality"));
    }
    let mut visited = BTreeSet::new();
    for (index, part) in descriptor.parts.iter().enumerate() {
        let mut ancestors = BTreeSet::new();
        let mut current = Some(index);
        while let Some(ancestor) = current.filter(|ancestor| !visited.contains(ancestor)) {
            if !ancestors.insert(ancestor) {
                return Err(invalid(format!("cyclic part placement for `{}`", part.id)));
            }
            current = descriptor.parts[ancestor]
                .parent
                .as_deref()
                .and_then(|parent| parts.get(parent).copied());
        }
        visited.append(&mut ancestors);
    }
    let counts = minimum_part_counts(descriptor, &parts)?;
    for public in &descriptor.public_parts {
        if public.cardinality == PublicCardinality::One
            && let Some(&index) = parts.get(public.part.as_str())
            && (descriptor.parts[index].required_when.is_some() || counts[index] != 1)
        {
            return Err(invalid(format!(
                "public part `{}` requires an unconditional private part",
                public.key
            )));
        }
    }
    Ok(counts)
}

fn valid_delimited_key(key: &str, delimiter: char) -> bool {
    key.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && key.split(delimiter).all(|segment| {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn minimum_part_counts(
    descriptor: &TagDescriptor,
    indices: &BTreeMap<&str, usize>,
) -> Result<Vec<u32>, DescriptorError> {
    // Each edge raises a lower bound. Start with unconditional requirements and
    // propagate only changes so long chains need just one pass through their edges.
    enum Requirement {
        Present(usize, u32),
        SameCount(usize),
    }
    let mut edges: Vec<Vec<_>> = descriptor.parts.iter().map(|_| Vec::new()).collect();
    let mut pending = Vec::new();
    let mut counts = vec![0; descriptor.parts.len()];
    for (index, part) in descriptor.parts.iter().enumerate() {
        if let Some(&condition) = part
            .required_when
            .as_deref()
            .filter(|key| *key != "root")
            .and_then(|key| indices.get(key))
        {
            edges[condition].push(Requirement::Present(index, part.min));
        } else if part.min > 0 {
            counts[index] = part.min;
            pending.push(index);
        }
        if let Some(&pair) = part.pair.as_deref().and_then(|key| indices.get(key)) {
            edges[index].push(Requirement::SameCount(pair));
        }
        if part.placement == Placement::DescendantOf
            && let Some(&parent) = part
                .parent
                .as_deref()
                .filter(|key| *key != "root")
                .and_then(|key| indices.get(key))
        {
            edges[index].push(Requirement::Present(parent, 1));
        }
    }
    while let Some(index) = pending.pop() {
        for edge in &edges[index] {
            let (target, count) = match *edge {
                Requirement::Present(target, min) => (target, min),
                Requirement::SameCount(target) => (target, counts[index]),
            };
            if count > counts[target] {
                counts[target] = count;
                pending.push(target);
            }
        }
    }
    for (part, &count) in descriptor.parts.iter().zip(&counts) {
        if part.max.is_some_and(|max| count > max) || part.placement == Placement::Root && count > 1
        {
            return Err(invalid(format!(
                "unsatisfiable part cardinality for `{}`",
                part.id
            )));
        }
    }
    Ok(counts)
}

fn invalid(message: impl Into<String>) -> DescriptorError {
    DescriptorError(message.into())
}

fn json<T: serde::de::DeserializeOwned>(source: &str) -> Result<T, DescriptorError> {
    serde_json::from_str(source).map_err(|error| invalid(error.to_string()))
}

fn trim_json_start(source: &str) -> &str {
    source.trim_start_matches([' ', '\n', '\r', '\t'])
}

fn take_json(source: &str) -> Result<(&str, &str), DescriptorError> {
    // Keep the original descriptor bytes so the shared decoder enforces JCS number
    // and duplicate-member rules, including inside wire defaults.
    let source = trim_json_start(source);
    let mut values = serde_json::Deserializer::from_str(source).into_iter::<IgnoredAny>();
    values
        .next()
        .ok_or_else(|| invalid("expected JSON value"))?
        .map_err(|error| invalid(error.to_string()))?;
    Ok(source.split_at(values.byte_offset()))
}

fn object_members(source: &str) -> Result<BTreeMap<String, &str>, DescriptorError> {
    let mut members = BTreeMap::new();
    read_entries(source, true, |key, value| {
        if members.insert(key, value).is_some() {
            return Err(invalid("duplicate JSON object member"));
        }
        Ok(())
    })?;
    Ok(members)
}

fn read_entries<'a>(
    source: &'a str,
    object: bool,
    mut visit: impl FnMut(String, &'a str) -> Result<(), DescriptorError>,
) -> Result<(), DescriptorError> {
    let (open, close) = if object { ('{', '}') } else { ('[', ']') };
    let mut rest = trim_json_start(source)
        .strip_prefix(open)
        .ok_or_else(|| invalid("expected descriptor object or array"))?;
    if let Some(tail) = trim_json_start(rest).strip_prefix(close) {
        return end_json(tail);
    }
    loop {
        let key = if object {
            let (key, after_key) = take_json(rest)?;
            rest = trim_json_start(after_key)
                .strip_prefix(':')
                .ok_or_else(|| invalid("expected JSON object colon"))?;
            json::<String>(key)?
        } else {
            String::new()
        };
        let (value, after_value) = take_json(rest)?;
        visit(key, value)?;
        let after_value = trim_json_start(after_value);
        if let Some(tail) = after_value.strip_prefix(close) {
            return end_json(tail);
        }
        rest = after_value
            .strip_prefix(',')
            .ok_or_else(|| invalid("expected JSON comma or end"))?;
    }
}

fn end_json(tail: &str) -> Result<(), DescriptorError> {
    if trim_json_start(tail).is_empty() {
        Ok(())
    } else {
        Err(invalid("trailing JSON input"))
    }
}

/// Package projection used for resolving one Fret document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagScope {
    pub(crate) package: String,
    pub(crate) aliases: BTreeMap<String, String>,
    pub(crate) imports: Vec<String>,
    pub(crate) import_packages: BTreeMap<String, String>,
}

/// Failure resolving a tag in a document’s package scope.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum TagResolveError {
    /// Multiple visible packages supply the requested tag.
    #[error("ambiguous tag `{name}` in packages {packages:?}")]
    Ambiguous {
        /// Tag spelling that could not be resolved uniquely.
        name: String,
        /// Candidate descriptor packages.
        packages: Vec<String>,
    },
}

impl TagScope {
    /// Adds a resolved import, preserving the distinction between qualified and unqualified names.
    pub fn add_import(&mut self, path: &str, package: &str, alias: Option<&str>) {
        self.import_packages
            .insert(path.to_owned(), package.to_owned());
        if let Some(alias) = alias {
            self.aliases.insert(alias.to_owned(), package.to_owned());
        } else if !package.is_empty() {
            self.imports.push(package.to_owned());
        }
    }

    /// Sets the package owning the current document.
    pub fn with_package(mut self, package: String) -> Self {
        self.package = package;
        self
    }

    /// Sets the packages searched for unqualified tags.
    pub fn with_imports(mut self, imports: Vec<String>) -> Self {
        self.imports = imports;
        self
    }

    /// Sets the local import aliases mapped to descriptor packages.
    pub fn with_aliases(mut self, aliases: BTreeMap<String, String>) -> Self {
        self.aliases = aliases;
        self
    }

    /// Sets the authored import paths mapped to their resolved descriptor packages.
    pub fn with_import_packages(mut self, import_packages: BTreeMap<String, String>) -> Self {
        self.import_packages = import_packages;
        self
    }

    /// Package owning the current document.
    pub fn package(&self) -> &str {
        &self.package
    }

    /// Local import aliases mapped to descriptor packages.
    pub fn aliases(&self) -> &BTreeMap<String, String> {
        &self.aliases
    }

    /// Packages searched for unqualified tags.
    pub fn imports(&self) -> &[String] {
        &self.imports
    }

    /// Authored import paths mapped to their resolved descriptor packages.
    /// This records provenance for aliases and host-defined package roots.
    pub fn import_packages(&self) -> &BTreeMap<String, String> {
        &self.import_packages
    }

    /// Resolve descriptor packages from the same import mapping used for source declarations.
    pub fn for_document(
        index: &crate::semantic::DocumentIndex,
        catalog: &DescriptorCatalog,
        mut resolve: impl FnMut(&str) -> Option<fret_data::asset::AssetUri>,
    ) -> Self {
        let package = fret_data::asset::AssetUri::new(index.uri())
            .ok()
            .and_then(|uri| uri.package_id().map(str::to_owned))
            .unwrap_or_default();
        Self::for_packages(index, catalog, package, |path| {
            resolve(path)?.package_id().map(str::to_owned)
        })
    }

    /// Resolves descriptor names when the document URI represents a physical package directory.
    pub fn for_packages(
        index: &crate::semantic::DocumentIndex,
        catalog: &DescriptorCatalog,
        package: String,
        mut resolve: impl FnMut(&str) -> Option<String>,
    ) -> Self {
        let mut scope = Self {
            package,
            ..Self::default()
        };
        for import in index.imports() {
            let Some(package) = resolve(&import.path) else {
                continue;
            };
            if !catalog.iter().any(|tag| tag.package == package) {
                continue;
            }
            scope
                .import_packages
                .insert(import.path.clone(), package.clone());
            if let Some(alias) = &import.alias {
                scope.aliases.insert(alias.clone(), package);
            } else if !scope.imports.contains(&package) {
                scope.imports.push(package);
            }
        }
        scope
    }

    /// Resolve a qualified alias, or search the local, imported and standard tiers in order.
    pub fn resolve<'a>(
        &self,
        catalog: &'a DescriptorCatalog,
        name: &str,
    ) -> Result<Option<&'a TagDescriptor>, TagResolveError> {
        if let Some(controller) = name.strip_prefix("headless::") {
            let key = project::controller_key(controller);
            return resolve_tier(
                name,
                catalog
                    .iter()
                    .filter(|tag| {
                        tag.package != "fret-data"
                            || matches!(tag.key.as_str(), "text_input" | "text_area")
                    })
                    .filter(|tag| project::controller_key(&tag.key) == key),
            );
        }
        if let Some((alias, key)) = name.split_once("::") {
            return Ok(self
                .aliases
                .get(alias)
                .and_then(|package| catalog.get(package, key)));
        }
        if let Some(local) = catalog.get(&self.package, name) {
            return Ok(Some(local));
        }
        let imported = resolve_tier(
            name,
            self.imports
                .iter()
                .filter_map(|package| catalog.get(package, name)),
        )?;
        if imported.is_some() {
            return Ok(imported);
        }
        resolve_tier(
            name,
            STANDARD_PACKAGES.iter().filter_map(|package| {
                let builtin = standard_catalog().get(package, name)?;
                (catalog.get(package, name) == Some(builtin)).then_some(builtin)
            }),
        )
    }
}

fn resolve_tier<'a>(
    name: &str,
    tags: impl IntoIterator<Item = &'a TagDescriptor>,
) -> Result<Option<&'a TagDescriptor>, TagResolveError> {
    let found: BTreeMap<_, _> = tags.into_iter().map(|tag| (&tag.package, tag)).collect();
    if found.len() > 1 {
        return Err(TagResolveError::Ambiguous {
            name: name.into(),
            packages: found.into_keys().cloned().collect(),
        });
    }
    Ok(found.into_values().next())
}

/// Iterates the source properties a tag accepts, with descriptor metadata where available.
pub fn descriptor_properties<'a>(
    tag: &'a TagDescriptor,
) -> impl Iterator<Item = &'a PropertyDescriptor> {
    let native = native_tag(tag);
    let admits = move |name: &str| admits_property(tag, native, name);
    let declared = tag
        .properties
        .iter()
        .filter(move |property| admits(&property.key));
    let common: &'a [PropertyDescriptor] = general_descriptor_properties();
    let element: &'a [PropertyDescriptor] = native.map_or(&[], element_descriptor_properties);
    let inherited = common.iter().chain(element).filter(move |property| {
        admits(&property.key)
            && !tag
                .properties
                .iter()
                .any(|declared| matches_source_key(&declared.key, &property.key))
    });
    declared.chain(inherited)
}

/// Resolves an authored property or alias to its descriptor.
pub fn canonical_descriptor_property<'a>(
    tag: &'a TagDescriptor,
    name: &str,
) -> Option<&'a PropertyDescriptor> {
    let native = native_tag(tag);
    admits_property(tag, native, name).then_some(())?;
    descriptor_properties(tag).find(|property| {
        matches_source_key(&property.key, name)
            || property
                .aliases
                .iter()
                .any(|alias| matches_source_key(alias, name))
    })
}

fn native_tag(tag: &TagDescriptor) -> Option<&str> {
    (STANDARD_PACKAGES.contains(&tag.package.as_str())
        && standard_catalog().get(&tag.package, &tag.key) == Some(tag))
    .then_some(tag.key.as_str())
}

fn admits_property(tag: &TagDescriptor, native: Option<&str>, name: &str) -> bool {
    let Some(native) = native else { return true };
    let name = source_property_key(name);
    if AuthoringSchema::css_migration_hint(&name).is_some()
        || matches!(name.as_str(), "padding" | "container.width")
    {
        return false;
    }
    if native == "custom" {
        return AuthoringSchema::COMMON_PROPERTIES.contains(&name.as_str());
    }
    native_property_allowed(native, &name).unwrap_or_else(|| {
        AuthoringSchema::COMMON_PROPERTIES.contains(&name.as_str())
            || standard_own_properties()
                .get(&(tag.package.clone(), tag.key.clone()))
                .is_some_and(|keys| keys.contains(&name))
    })
}

fn standard_own_properties() -> &'static BTreeMap<(String, String), BTreeSet<String>> {
    static PROPERTIES: OnceLock<BTreeMap<(String, String), BTreeSet<String>>> = OnceLock::new();
    PROPERTIES.get_or_init(|| {
        ProjectCatalog::standard()
            .tags()
            .iter()
            .map(|spec| {
                let descriptor =
                    try_authoring_descriptor(spec).expect("valid standard tag projection");
                let keys = spec
                    .properties()
                    .map(|property| source_property_key(property.name))
                    .collect();
                ((descriptor.package, descriptor.key), keys)
            })
            .collect()
    })
}

/// Converts a descriptor property key to its canonical source spelling.
pub fn source_property_key(key: &str) -> String {
    key.replace('-', "_")
}

pub(crate) fn matches_source_key(runtime: &str, source: &str) -> bool {
    runtime == source
        || runtime
            .bytes()
            .map(|byte| if byte == b'-' { b'_' } else { byte })
            .eq(source.bytes())
}

/// Common properties in the v1 authoring surface.
pub fn general_descriptor_properties() -> &'static [PropertyDescriptor] {
    static PROPERTIES: OnceLock<Vec<PropertyDescriptor>> = OnceLock::new();
    PROPERTIES.get_or_init(|| {
        let runtime = TagSpec::new("box", &[])
            .try_descriptor("fret-data", 1, "fret-data.box")
            .unwrap();
        AuthoringSchema::COMMON_PROPERTIES
            .iter()
            .map(|name| authoring_property(&runtime, name))
            .collect()
    })
}

fn element_descriptor_properties(tag: &str) -> &'static [PropertyDescriptor] {
    static PROPERTIES: OnceLock<BTreeMap<&str, Vec<PropertyDescriptor>>> = OnceLock::new();
    PROPERTIES
        .get_or_init(|| {
            AuthoringSchema::ELEMENT_PROPERTIES
                .iter()
                .filter_map(|&(key, names)| {
                    let runtime = standard_catalog().get("fret-data", key)?;
                    Some((
                        key,
                        names
                            .iter()
                            .filter(|name| !AuthoringSchema::COMMON_PROPERTIES.contains(name))
                            .map(|name| authoring_property(runtime, name))
                            .collect(),
                    ))
                })
                .collect()
        })
        .get(tag)
        .map_or(&[], Vec::as_slice)
}

fn authoring_property(tag: &TagDescriptor, name: &str) -> PropertyDescriptor {
    let runtime = name.replace('_', "-");
    let runtime = match name {
        "pad" => "padding",
        "cols" => "grid-template-columns",
        "rows" => "grid-template-rows",
        "icon" | "path" if tag.key == "icon" => "icon-path",
        _ => canonical_property(&tag.key, &runtime),
    };
    let mut property = tag
        .properties
        .iter()
        .find(|property| property.key == runtime)
        .cloned()
        .unwrap_or_else(|| PropertyDescriptor {
            key: name.into(),
            kind: "Value".into(),
            nullable: false,
            modes: [BindingMode::Fixed, BindingMode::Read].into(),
            forward: false,
            port: None,
            aliases: BTreeSet::new(),
            codec: None,
            required: false,
            default: None,
            effects: [PropertyEffect::Control].into(),
        });
    property.key = name.into();
    property.aliases.clear();
    property.kind = match name {
        "w" | "h" | "size" | "len" => "Size",
        "line_height" => "RatioScale",
        "a11y" | "a11y_label" | "a11y_role" => "String",
        "cols" | "rows" => "List<TrackSize>",
        "text" | "content" if tag.key == "text" => "String",
        "rich" | "rich_text" | "text" | "content" if tag.key == "rich_text" => "RichText",
        _ => return property,
    }
    .into();
    property
}

/// Find the Presence port independently of the spelling of its property or ID.
pub fn presence_port(tag: &TagDescriptor) -> Option<&PortDescriptor> {
    tag.ports
        .iter()
        .find(|port| port.phase == PortPhase::Presence)
}

#[cfg(test)]
mod authoring_properties_tests {
    use super::*;

    #[test]
    fn all_standard_tags_exclude_legacy_css_from_source_and_docs() {
        let illegal = [
            "width",
            "min_width",
            "max_width",
            "padding",
            "padding-left",
            "padding_left",
            "flex_grow",
            "container.width",
        ];
        for tag in standard_catalog().iter() {
            let docs = crate::docs::symbol_docs(tag).unwrap();
            for property in illegal {
                assert!(
                    canonical_descriptor_property(tag, property).is_none(),
                    "{}: {property}",
                    tag.key
                );
                assert!(
                    !descriptor_properties(tag)
                        .any(|entry| source_property_key(&entry.key) == property),
                    "{}: {property}",
                    tag.key
                );
                assert!(
                    !docs.contains(&format!("`{property}` -")),
                    "{}: {property}",
                    tag.key
                );
            }
        }
        let grid = standard_catalog().get("fret-grid", "data_grid").unwrap();
        assert!(
            descriptor_properties(grid)
                .any(|property| source_property_key(&property.key) == "tile_width")
        );
    }
}
