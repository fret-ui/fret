//! Descriptor documentation and minimal Fret skin examples.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
};

use fret_compiler::{
    contract::{AuthoringSchema, DirectiveArgument, DirectiveSchema, QueryField},
    hir::wire_table::{
        CONTROLLERS, Cardinality, ControllerSpec, Ownership, Placement as WirePlacement,
        WireRoleSpec,
    },
};
use fret_data::schema::{
    BindingMode, DescriptorCatalog, DescriptorError, PartDescriptor, PayloadDescriptor, Placement,
    PropertyDescriptor, TagDescriptor,
};
use fret_syntax::ast::{self, AstNode};

use super::catalog::{
    TagScope, canonical_descriptor_property, descriptor_properties, presence_port,
    source_property_key, standard_catalog, validate_descriptor,
};

/// Render Markdown for `headless`, `headless::<Controller>`, or `headless::<Controller>::<Role>`.
pub fn headless_symbol_docs(
    catalog: &DescriptorCatalog,
    symbol: &str,
) -> Result<Option<String>, DescriptorError> {
    if symbol == "headless" {
        let mut output = String::from("# Headless Controllers\n\n");
        for ctrl in CONTROLLERS {
            let roles = if ctrl.roles.is_empty() {
                "none".to_owned()
            } else {
                ctrl.roles
                    .iter()
                    .map(|role| format!("`{}`", role.nominal))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let _ = writeln!(
                output,
                "- `headless::{}` (runtime tag `{}`) - roles: {roles}",
                ctrl.name, ctrl.tag
            );
        }
        return Ok(Some(output));
    }
    let Some(rest) = symbol.strip_prefix("headless::") else {
        return Ok(None);
    };
    if let Some((ctrl_name, role_name)) = rest.split_once("::") {
        let Some(ctrl) = CONTROLLERS.iter().find(|c| c.name == ctrl_name) else {
            return Ok(None);
        };
        let Some(role) = ctrl.roles.iter().find(|r| r.nominal == role_name) else {
            return Ok(None);
        };
        let tag = catalog.iter().find(|tag| tag.key == ctrl.tag);
        return Ok(Some(headless_role_docs(ctrl, role, tag)));
    }
    let Some(ctrl) = CONTROLLERS.iter().find(|c| c.name == rest) else {
        let controller = match rest {
            "SegmentedControl" => "RadioGroup",
            _ => return Ok(None),
        };
        return Ok(Some(format!(
            "`{rest}` is a component. For its controller and wire roles, see `fret docs headless::{controller}`.\n"
        )));
    };
    let mut output = format!(
        "# `headless::{}`\n\nUse with `wraps headless::{}` (runtime tag `{}`).\n",
        ctrl.name, ctrl.name, ctrl.tag
    );
    section(
        &mut output,
        "@wire Roles",
        ctrl.roles
            .iter()
            .map(|role| format_wire_role_line(ctrl, role)),
    );
    if let Some(tag) = catalog.iter().find(|tag| tag.key == ctrl.tag) {
        let base = symbol_docs(tag)?;
        let body = base
            .split_once("\n\n")
            .map_or(base.as_str(), |(_, tail)| tail);
        output.push('\n');
        output.push_str(body);
    }
    Ok(Some(output))
}

fn format_wire_role_line(ctrl: &ControllerSpec, role: &WireRoleSpec) -> String {
    let cardinality = match role.cardinality {
        Cardinality::ZeroOrOne => "0..=1",
        Cardinality::One => "1 (required)",
        Cardinality::ZeroOrMore => "0..*",
        Cardinality::OneOrMore => "1..* (required)",
    };
    let placement = match role.placement {
        WirePlacement::Descendant => Cow::Borrowed("descendant"),
        WirePlacement::DirectChild => Cow::Borrowed("direct child"),
        WirePlacement::DescendantOf(parent) => Cow::Owned(format!("descendant of `{parent}`")),
        WirePlacement::DirectChildOrChildOf(parent) => {
            Cow::Owned(format!("direct child or child of `{parent}`"))
        }
    };
    let ownership = match role.ownership {
        Ownership::Primary => "primary",
        Ownership::Decorator => "decorator",
    };
    let mut line = format!(
        "`headless::{}::{}` (part `{}`) - {cardinality} - {placement} - {ownership}",
        ctrl.name, role.nominal, role.name
    );
    if let Some(max) = role.max_count
        && max > 1
    {
        let _ = write!(line, " - max {max}");
    }
    if role.projected {
        line.push_str(" - projected");
    }
    if !role.routes.is_empty() {
        let _ = write!(line, " - routes {:?}", role.routes);
    }
    if let Some(paired) = role.paired_role
        && let Some(other) = ctrl.roles.iter().find(|r| r.wire.role == paired)
    {
        let _ = write!(line, " - paired with `{}`", other.nominal);
    }
    line
}

fn headless_role_docs(
    ctrl: &ControllerSpec,
    role: &WireRoleSpec,
    tag: Option<&TagDescriptor>,
) -> String {
    let mut output = format!(
        "# `headless::{}::{}`\n\nWire role on `headless::{}` (runtime part `{}`, wire id `{}:{}`).\n\n- {}\n",
        ctrl.name,
        role.nominal,
        ctrl.name,
        role.name,
        role.wire.controller.0,
        role.wire.role.0,
        format_wire_role_line(ctrl, role),
    );
    if let Some(tag) = tag {
        section(
            &mut output,
            "Part Contract",
            tag.parts
                .iter()
                .filter(|part| part.id() == role.name)
                .map(|part| {
                    let max = part
                        .max()
                        .map_or_else(|| "profile limit".into(), |max| max.to_string());
                    let mut text = format!(
                        "`{}` - {:?} - {} to {max}",
                        part.id(),
                        part.placement(),
                        part.min()
                    );
                    for (label, target) in [
                        ("parent", part.parent()),
                        ("required with", part.required_when()),
                        ("key", part.key()),
                        ("paired with", part.pair()),
                    ] {
                        if let Some(target) = target {
                            let _ = write!(text, " - {label} `{target}`");
                        }
                    }
                    text
                }),
        );
        section(
            &mut output,
            "Events",
            tag.events
                .iter()
                .filter(|event| event.owner() == role.name)
                .map(|event| format!("`{}` - owner `{}`", event.key(), event.owner())),
        );
        section(
            &mut output,
            "Outputs",
            tag.outputs
                .iter()
                .filter(|item| item.source() == role.name)
                .map(|item| {
                    format!(
                        "`{}` - `{}` from `{}` - {:?} - {:?}",
                        item.key(),
                        item.kind(),
                        item.source(),
                        item.visibility(),
                        item.usage()
                    )
                }),
        );
        section(
            &mut output,
            "Public Parts",
            tag.public_parts
                .iter()
                .filter(|item| item.part() == role.name)
                .map(|item| {
                    format!(
                        "`{}` - `{}` - {:?} - style groups {:?}",
                        item.key(),
                        item.part(),
                        item.cardinality(),
                        item.style_groups()
                    )
                }),
        );
    }
    output
}

/// Render Markdown for an already resolved tag from any descriptor catalog.
pub fn symbol_docs(tag: &TagDescriptor) -> Result<String, DescriptorError> {
    let mut output = format!(
        "# `{}::{}`\n\nContract {} - `{}`\n\nSHA-256 `{}`\n",
        tag.package,
        tag.key,
        tag.contract,
        tag.behavior,
        tag.try_digest()?
    );
    section(
        &mut output,
        "Capabilities",
        tag.capabilities.iter().map(|item| format!("`{item}`")),
    );
    section(
        &mut output,
        "Properties",
        descriptor_properties(tag).map(|property| {
            let mut text = format!(
                "`{}` - `{}` - {:?}",
                source_key(property.key()),
                source_type(property),
                property.modes()
            );
            if property.required() {
                text.push_str(" - required");
            }
            if property.forward() {
                text.push_str(" - forwardable");
            }
            let aliases: Vec<_> = property
                .aliases()
                .iter()
                .map(|alias| source_key(alias))
                .filter(|alias| canonical_descriptor_property(tag, alias).is_some())
                .collect();
            if !aliases.is_empty() {
                let _ = write!(text, " - aliases {aliases:?}");
            }
            if let Some(codec) = property.codec() {
                let _ = write!(text, " - codec `{codec}`");
            }
            if let Some(default) = property.default() {
                let _ = write!(
                    text,
                    " - default `{}`",
                    serde_json::to_string(default).expect("wire value serializes")
                );
            }
            if tag.template_ref_props.contains(property.key()) {
                let _ = write!(
                    text,
                    " - names a template in the declaring module (runtime key `{}`)",
                    property.key()
                );
            }
            if let Some(docs) = builtin_property_docs(tag, property.key()) {
                let _ = write!(text, " - {docs}");
            }
            text
        }),
    );
    section(
        &mut output,
        "Ports",
        tag.ports.iter().map(|port| {
            let mut text = format!(
                "`{}` - {:?} - property `{}`",
                port.id(),
                port.phase(),
                port.property()
            );
            if let Some(default) = port.default() {
                let _ = write!(text, " - default `{default}`");
            }
            if let Some(request) = port.request() {
                let _ = write!(text, " - request `{request}` - commit {:?}", port.commit());
            }
            text
        }),
    );
    section(
        &mut output,
        "Parts",
        tag.parts.iter().map(|part| {
            let max = part
                .max()
                .map_or_else(|| "profile limit".into(), |max| max.to_string());
            let mut text = format!(
                "`{}` - {:?} - {} to {max}",
                part.id(),
                part.placement(),
                part.min()
            );
            for (label, target) in [
                ("parent", part.parent()),
                ("required with", part.required_when()),
                ("key", part.key()),
                ("paired with", part.pair()),
            ] {
                if let Some(target) = target {
                    let _ = write!(text, " - {label} `{target}`");
                }
            }
            text
        }),
    );
    section(
        &mut output,
        "Events",
        tag.events.iter().map(|event| {
            let payload = match event.payload() {
                PayloadDescriptor::None {} => "no payload".into(),
                PayloadDescriptor::Value {
                    kind,
                    nullable,
                    codec,
                } => {
                    let suffix = if *nullable { "?" } else { "" };
                    let codec = codec
                        .as_ref()
                        .map_or_else(String::new, |codec| format!(" - codec `{codec}`"));
                    format!("`{kind}{suffix}`{codec}")
                }
                PayloadDescriptor::Fields { fields } => fields
                    .iter()
                    .map(|field| {
                        let nullable = if field.nullable() { "?" } else { "" };
                        format!("`{}: {}{nullable}`", field.name(), field.kind())
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            };
            format!("`{}` - owner `{}` - {payload}", event.key(), event.owner())
        }),
    );
    section(
        &mut output,
        "Outputs",
        tag.outputs.iter().map(|item| {
            format!(
                "`{}` - `{}` from `{}` - {:?} - {:?} - {:?}",
                item.key(),
                item.kind(),
                item.source(),
                item.owner(),
                item.visibility(),
                item.usage()
            )
        }),
    );
    let _ = writeln!(
        output,
        "\n## Focus\n\nOwner `{}` - parked input `{}`",
        tag.focus.owner(),
        tag.focus.parked_input()
    );
    if let Some(part) = &tag.active_descendant {
        let _ = writeln!(output, "\nActive descendant `{part}`");
    }
    section(
        &mut output,
        "Public Parts",
        tag.public_parts.iter().map(|item| {
            format!(
                "`{}` - `{}` - {:?} - style groups {:?}",
                item.key(),
                item.part(),
                item.cardinality(),
                item.style_groups()
            )
        }),
    );
    section(
        &mut output,
        "Directives",
        tag.directives.iter().map(|item| {
            format!(
                "`@{}` - `{}` - owners {:?} - capabilities {:?} - dependencies {:?}",
                item.key(),
                item.payload(),
                item.owners(),
                item.capabilities(),
                item.dependencies()
            )
        }),
    );
    if let Ok(skin) = minimal_skin(tag) {
        let _ = writeln!(output, "\n## Minimal Skin\n\n```fret\n{skin}```");
    }
    Ok(output)
}

/// Describes native source contracts richer than the descriptor's wire type.
pub fn builtin_property_docs(tag: &TagDescriptor, key: &str) -> Option<&'static str> {
    (tag.package == "fret-data" && tag.key == "scroll_view" && key == "scroll_bounce").then_some(
        "Controls overscroll and rebound. Supply all five fields \
         (`enabled: Bool`, `resistance: Ratio`, `max_overscroll: Length`, \
         `response: Number`, `damping: Number`) or pass `null` to restore the engine default. \
         All numbers must be finite. Resistance is 0..=1, max_overscroll is 0..=4096 logical pixels \
         (no percentages), response is 0.0001..=1000 and damping is 0.0001..=16.",
    )
}

/// Renders the language contract for an `@` directive or a built-in query field.
pub fn builtin_symbol_docs(symbol: &str) -> Option<String> {
    if let Some(name) = symbol.strip_prefix('@') {
        return Some(directive_docs(AuthoringSchema::directive(name)?));
    }
    let (prefix, name) = symbol.split_once('.')?;
    let field = AuthoringSchema::QUERY_FIELDS
        .iter()
        .find(|field| field.root().prefix() == prefix && field.name() == name)?;
    Some(query_field_docs(field))
}

pub(crate) fn directive_signature(directive: &DirectiveSchema) -> String {
    let args = directive
        .arguments()
        .iter()
        .map(|argument| {
            let optional = if argument.is_required() { "" } else { "?" };
            format!("{}{optional}: {}", argument.name(), argument.kind())
        })
        .collect::<Vec<_>>()
        .join(", ");
    format!("@{}({args})", directive.name())
}

// The v1 schema types Curve without enumerating the runtime's named presets.
pub(crate) fn directive_keywords(argument: &DirectiveArgument) -> &'static [&'static str] {
    if argument.kind() == "Curve" && argument.keywords().is_empty() {
        &["linear", "ease", "ease_in", "ease_out", "ease_in_out"]
    } else {
        argument.keywords()
    }
}

pub(crate) fn directive_docs(directive: &DirectiveSchema) -> String {
    let mut output = format!(
        "`{}`\n\n{}\n\nAttachment target: {}.\n",
        directive_signature(directive),
        directive.description(),
        directive.target().description(),
    );
    if directive.name() == "flip" {
        output.push_str("\nAttach to the node head or its property list.\n");
    }
    section(
        &mut output,
        "Arguments",
        directive
            .arguments()
            .iter()
            .map(|arg| directive_argument_docs(directive, arg)),
    );
    output
}

pub(crate) fn directive_argument_docs(
    directive: &DirectiveSchema,
    argument: &DirectiveArgument,
) -> String {
    let required = if argument.is_required() {
        "required"
    } else {
        "optional"
    };
    let position = if argument.is_positional() {
        " positional"
    } else {
        ""
    };
    let mut output = format!(
        "`{}: {}` ({required}{position})",
        argument.name(),
        argument.kind(),
    );
    match (directive.name(), argument.name()) {
        ("flip", "curve") => output.push_str(" - default curve .ease_out"),
        ("flip", "mode") => output.push_str(" - default mode .redraw"),
        _ => {}
    }
    if !directive_keywords(argument).is_empty() {
        let values = directive_keywords(argument)
            .iter()
            .chain(argument.aliases())
            .map(|value| format!("`.{value}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = write!(output, " - {values}");
    }
    if let Some(example) = argument.example() {
        let _ = write!(output, " - for example `{example}`");
    }
    output
}

pub(crate) fn query_field_docs(field: &QueryField) -> String {
    format!(
        "`{}.{}: {}`\n\n{}",
        field.root().prefix(),
        field.name(),
        field.type_name(),
        field.description(),
    )
}

fn section(output: &mut String, title: &str, entries: impl Iterator<Item = String>) {
    let mut entries = entries.peekable();
    if entries.peek().is_some() {
        let _ = writeln!(output, "\n## {title}\n");
        for entry in entries {
            let _ = writeln!(output, "- {entry}");
        }
    }
}

/// Failure generating a minimal skin from a controller descriptor.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SkinError {
    /// The supplied controller contract failed validation.
    #[error("invalid skin descriptor: {0}")]
    InvalidDescriptor(#[from] fret_data::schema::DescriptorError),
    /// Part placement or cardinality cannot be satisfied.
    #[error("cannot satisfy the part placement or cardinality for `{0}`")]
    UnsatisfiablePart(String),
    /// The generated skin failed source validation.
    #[error("generated skin fails Fret validation: {0}")]
    InvalidSource(String),
}

/// Generate a syntax- and descriptor-validated skin for the descriptor's package.
/// Required inputs use typed parameters with sample defaults where available.
pub fn minimal_skin(tag: &TagDescriptor) -> Result<String, SkinError> {
    fret_data::schema::validate_descriptor(tag)?;
    let counts = validate_descriptor(tag)?;
    let catalog = skin_catalog(tag)?;
    let scope = TagScope {
        package: tag.package.clone(),
        ..Default::default()
    };
    let child_tag = catalog
        .get("fret-data", "col")
        .ok_or_else(|| SkinError::InvalidSource("missing descriptor for col".into()))?;
    let mut children: BTreeMap<&str, Vec<(&PartDescriptor, u32)>> = BTreeMap::new();
    let mut root = None;
    for (part, count) in tag
        .parts
        .iter()
        .zip(counts)
        .filter(|(part, count)| *count != 0 && !super::parts::is_implicit_root_part(part))
    {
        match part.placement() {
            Placement::Root if count == 1 && root.is_none() => root = Some(part),
            Placement::Root => return Err(SkinError::UnsatisfiablePart(part.id().to_owned())),
            Placement::DescendantOf => children
                .entry(part.parent().unwrap_or("root"))
                .or_default()
                .push((part, count)),
            _ => children.entry("root").or_default().push((part, count)),
        }
    }

    let component = if tag.key == "MinimalSkin" {
        "ControlSkin"
    } else {
        "MinimalSkin"
    };
    let mut parameters = Vec::new();
    let mut properties = Vec::new();
    let mut input_types = BTreeSet::new();
    let mut output = String::from("@fret(1)\n\n");
    for (index, property) in tag
        .properties
        .iter()
        .enumerate()
        .filter(|(_, property)| property.required())
    {
        let key = source_key(property.key());
        if tag.key == "host_slot" && key == "key" {
            properties.push("key: \"control\"".into());
            continue;
        }
        let input = format!("skin_input_{index}");
        let fixed = property.modes().contains(&BindingMode::Fixed);
        let (mode, operator) = if property.modes().contains(&BindingMode::Read) || fixed {
            ("", ": ")
        } else if property.modes().contains(&BindingMode::Write) {
            ("inout ", " <=> ")
        } else {
            return Err(SkinError::InvalidSource(format!(
                "no binding mode for `{key}`"
            )));
        };
        if fixed && property.kind() == "Object" {
            properties.push(format!("{key}: {{}}"));
            continue;
        }
        let ty = input_type(property.kind(), property.nullable());
        input_types.extend(type_names(property.kind()));
        let default = if mode.is_empty() {
            sample_input(property.kind(), property.nullable(), tag)
                .map_or_else(String::new, |value| format!(" = {value}"))
        } else {
            String::new()
        };
        parameters.push(format!("{mode}{input}: {ty}{default}"));
        properties.push(format!("{key}{operator}{input}"));
    }
    if let Some(port) = presence_port(tag)
        && !canonical_descriptor_property(tag, port.property())
            .is_some_and(|property| property.required())
        && let Some(property) =
            canonical_descriptor_property(tag, port.default().unwrap_or(port.property()))
        && !property.required()
        && property.modes().contains(&BindingMode::Fixed)
    {
        properties.push(format!("{}: true", source_key(property.key())));
    }
    if let Some(key) = root.and_then(|part| part.key())
        && !canonical_descriptor_property(tag, key).is_some_and(|property| property.required())
    {
        properties.push(part_key(tag, tag, key, 0)?);
    }
    write_input_types(&mut output, tag, input_types);
    let _ = write!(
        output,
        "export component {component}({}) {{\n    {} &control",
        parameters.join(", "),
        tag.key
    );
    if !properties.is_empty() {
        let _ = write!(output, "({})", properties.join(", "));
    }
    if let Some(part) = root {
        let _ = write!(output, " as part {}", source_key(part.id()));
    }
    if children.is_empty() {
        output.push_str("\n}\n");
    } else {
        output.push_str(" {\n");
        write_parts(&mut output, tag, child_tag, &children, "root", 2)?;
        if let Some(part) = root.filter(|part| part.id() != "root") {
            write_parts(&mut output, tag, child_tag, &children, part.id(), 2)?;
        }
        output.push_str("    }\n}\n");
    }
    let parsed = fret_syntax::parse(&output);
    if let Some(diagnostic) = parsed.diagnostics().first() {
        return Err(SkinError::InvalidSource(diagnostic.message().to_owned()));
    }
    let control = parsed
        .root()
        .descendants()
        .find_map(ast::Node::cast)
        .ok_or_else(|| SkinError::InvalidSource("missing control root".into()))?;
    super::parts::validate_control_parts(control.syntax(), tag, &catalog, &scope)
        .map_err(SkinError::InvalidSource)?;
    Ok(output)
}

fn skin_catalog(tag: &TagDescriptor) -> Result<Cow<'static, DescriptorCatalog>, SkinError> {
    let standard = standard_catalog();
    if standard.get(&tag.package, &tag.key) == Some(tag) {
        return Ok(Cow::Borrowed(standard));
    }
    let mut catalog = DescriptorCatalog::default();
    for builtin in standard
        .iter()
        .filter(|other| other.package != tag.package || other.key != tag.key)
    {
        catalog.register(builtin.clone())?;
    }
    catalog.register(tag.clone())?;
    Ok(Cow::Owned(catalog))
}

pub(crate) fn source_type(property: &PropertyDescriptor) -> String {
    format!(
        "{}{}",
        property.kind(),
        if property.nullable() { "?" } else { "" }
    )
}

fn input_type(kind: &str, nullable: bool) -> String {
    let kind = match kind {
        "I64" => "Int",
        "U64" => "u64",
        "Scalar" | "F64" => "Number",
        "Object" => "SkinRecord",
        "Value" | "Any" => "String",
        kind => kind,
    };
    format!("{kind}{}", if nullable { "?" } else { "" })
}

fn sample_input(kind: &str, nullable: bool, tag: &TagDescriptor) -> Option<&'static str> {
    Some(match kind {
        _ if nullable => "null",
        "Bool" => "false",
        "Color" => "#0000",
        "Int" | "I64" => "0",
        "u64" | "U64" | "RowKey" => "0u64",
        "Number" | "Scalar" | "F64" => "0.0",
        "Length" | "Size" => "0dp",
        "String" | "Value" | "Any" => r#""""#,
        _ if kind.starts_with("List<") => "[]",
        _ if kind.starts_with("Consensus<") => ".SameNull",
        "Object" => "{}",
        _ if tag
            .types
            .iter()
            .any(|record| record.id() == kind && record.codec() == "record") =>
        {
            "{}"
        }
        _ => return None,
    })
}

fn type_names(kind: &str) -> impl Iterator<Item = &str> {
    kind.split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .filter(|name| !name.is_empty())
}

fn write_input_types<'a>(
    output: &mut String,
    tag: &'a TagDescriptor,
    mut names: BTreeSet<&'a str>,
) {
    let mut records = BTreeSet::new();
    while let Some(record) = tag.types.iter().find(|record| {
        record.codec() == "record" && names.contains(record.id()) && !records.contains(record.id())
    }) {
        records.insert(record.id());
        for field in record.fields() {
            names.extend(type_names(field.kind()));
        }
    }
    if names.contains("Object") {
        output.push_str("struct SkinRecord {}\n\n");
    }
    if names.contains("Consensus") && !records.contains("Consensus") {
        output.push_str("enum Consensus<T> { Same(T), SameNull, Mixed, Unavailable(String) }\n\n");
    }
    for record in tag
        .types
        .iter()
        .filter(|record| records.contains(record.id()))
    {
        let _ = writeln!(output, "struct {} {{", record.id());
        for field in record.fields() {
            let nullable = field.nullable() || !field.required();
            let name = source_key(field.key());
            let ty = input_type(field.kind(), nullable);
            let _ = write!(output, "    {name}: {ty}");
            if let Some(default) = sample_input(field.kind(), nullable, tag) {
                let _ = write!(output, " = {default}");
            }
            output.push('\n');
        }
        output.push_str("}\n\n");
    }
}

pub(super) fn source_key(key: &str) -> String {
    source_property_key(key)
}

fn write_parts(
    output: &mut String,
    tag: &TagDescriptor,
    child_tag: &TagDescriptor,
    children: &BTreeMap<&str, Vec<(&PartDescriptor, u32)>>,
    parent: &str,
    depth: usize,
) -> Result<(), SkinError> {
    let Some(parts) = children.get(parent) else {
        return Ok(());
    };
    if depth >= 128 {
        return Err(SkinError::UnsatisfiablePart(parent.into()));
    }
    let indent = "    ".repeat(depth);
    for &(part, count) in parts {
        for occurrence in 0..count {
            if output.len() >= fret_syntax::ParseLimits::default().max_bytes as usize {
                return Err(SkinError::InvalidSource(
                    "source byte limit exceeded".into(),
                ));
            }
            let _ = write!(output, "{indent}{}", child_tag.key);
            if let Some(key) = part.key() {
                let _ = write!(output, "({})", part_key(tag, child_tag, key, occurrence)?);
            }
            if tag.package == "fret-base" {
                let controller = fret_compiler::hir::wire_table::CONTROLLERS
                    .iter()
                    .find(|c| c.tag == tag.key)
                    .ok_or_else(|| SkinError::UnsatisfiablePart(part.id().to_owned()))?;
                let role = controller
                    .roles
                    .iter()
                    .find(|r| r.name == source_key(part.id()))
                    .ok_or_else(|| SkinError::UnsatisfiablePart(part.id().to_owned()))?;
                let _ = write!(
                    output,
                    " @wire(headless::{}::{})",
                    controller.name, role.nominal
                );
            } else {
                let _ = write!(output, " as part {}", source_key(part.id()));
            }
            let has_children = occurrence == 0 && children.contains_key(part.id());
            if has_children {
                output.push_str(" {\n");
                write_parts(output, tag, child_tag, children, part.id(), depth + 1)?;
                let _ = writeln!(output, "{indent}}}");
            } else {
                output.push('\n');
            }
        }
    }
    Ok(())
}

fn part_key(
    tag: &TagDescriptor,
    owner: &TagDescriptor,
    key: &str,
    occurrence: u32,
) -> Result<String, SkinError> {
    let error = || {
        SkinError::InvalidSource(format!(
            "part key `{key}` cannot be expressed on `{}`",
            owner.key
        ))
    };
    let expected = canonical_descriptor_property(tag, key).ok_or_else(error)?;
    let property = canonical_descriptor_property(owner, key)
        .or_else(|| canonical_descriptor_property(owner, &source_key(key)))
        .filter(|property| property.modes().contains(&BindingMode::Fixed))
        .ok_or_else(error)?;
    let supports = |kind: &str, literal: &str| match kind {
        "RowKey" | "Any" | "Value" => true,
        "Int" | "I64" => literal == "Int",
        "u64" | "U64" => literal == "u64",
        _ => kind == literal,
    };
    let literal = ["String", "u64", "Int"]
        .into_iter()
        .find(|literal| supports(expected.kind(), literal) && supports(property.kind(), literal))
        .ok_or_else(error)?;
    let value = match literal {
        "String" => format!("\"part-{occurrence}\""),
        "u64" => format!("{occurrence}u64"),
        _ => occurrence.to_string(),
    };
    Ok(format!("{}: {value}", source_key(key)))
}
