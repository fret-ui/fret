//! Material admission, resource reflection and WGSL assembly.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};

use super::{
    GLYPH_SHADER_PRELUDE, MAX_NATIVE_MATERIAL_GROUP, MAX_PAYLOAD_BYTES, MaterialAdmissionError,
    MaterialAdmissionPolicy, MaterialBindingKind, MaterialBindingReflection,
    MaterialBindingSummary, MaterialPayloadFieldReflection, MaterialShaderDigest,
    MaterialShaderReflection, PAYLOAD_SLOT_BYTES, PAYLOAD_WORD_BYTES, QUAD_BACKDROP_SHADER_PRELUDE,
    QUAD_SHADER_PRELUDE, ShaderComposeError, ShaderComposer, ShaderFeatureFlags,
    ShaderModuleSource,
    compose::{ShaderParser, ShaderToken, shader_identifier_start},
};

mod usage;
use usage::{
    MaterialShaderUsage, MaterialTypeEnv, collect_function_callees, reaches_clip_coverage,
};

#[derive(Clone, Copy)]
struct MaterialAbi<'a> {
    vertex_entry: &'a str,
    fragment_entry: &'a str,
    reserved_groups: u32,
    is_glyph: bool,
    prelude: &'static str,
}

impl<'a> MaterialAbi<'a> {
    const GLYPH: Self = Self {
        vertex_entry: "",
        fragment_entry: "fret_glyph_material",
        reserved_groups: 2,
        is_glyph: true,
        prelude: GLYPH_SHADER_PRELUDE,
    };

    fn quad(vertex_entry: &'a str, fragment_entry: &'a str) -> Self {
        Self {
            vertex_entry,
            fragment_entry,
            reserved_groups: 1,
            is_glyph: false,
            prelude: QUAD_SHADER_PRELUDE,
        }
    }

    fn quad_backdrop(vertex_entry: &'a str, fragment_entry: &'a str) -> Self {
        Self {
            vertex_entry,
            fragment_entry,
            reserved_groups: 2,
            is_glyph: false,
            prelude: QUAD_BACKDROP_SHADER_PRELUDE,
        }
    }
}

/// Reflects a managed glyph function. Authors can use groups 2 through 3
/// on the portable tier and 2 through 7 on the native tier, subject to policy.
pub fn admit_glyph_material_wgsl(
    source: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    Ok(reflect_wgsl(source, MaterialAbi::GLYPH, policy)?.reflection)
}

/// Admits WGSL and inserts the glyph input declaration after leading directives.
pub fn custom_glyph_material_wgsl_source(
    source: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    Ok(reflect_wgsl(source, MaterialAbi::GLYPH, policy)?.assemble(source))
}

/// Links and admits a managed glyph material. The fret::prelude module exposes
/// the glyph input declaration without any atlas bindings.
pub fn admit_glyph_material_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    reflect_wesl(modules, entry_module, features, MaterialAbi::GLYPH, policy)
}

fn reflect_wgsl(
    source: &str,
    abi: MaterialAbi<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<ReflectedMaterialSource, MaterialAdmissionError> {
    check_material_module_count(1, policy)?;
    check_material_source_bytes(source.len(), policy)?;
    reflect_material_source(source, abi, source.len(), policy)
}

/// Reflects an authored WGSL material against the policy before backend compilation.
/// Binding coordinates must be nonnegative integer literals. When the policy permits
/// texture or sampler binding arrays, each element counts toward the resource budget.
/// An optional @payload(name, offset_bytes, size_bytes) attribute on a module
/// declaration reflects a named range of four-byte-aligned instance payload words.
pub fn admit_material_wgsl(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    Ok(reflect_wgsl(
        source,
        MaterialAbi::quad(vertex_entry, fragment_entry),
        policy,
    )?
    .reflection)
}

/// Admits authored WGSL and assembles the module for backend compilation.
/// Leading WGSL directives precede the material ABI. Payload annotations are consumed
/// by reflection and omitted from the compiled module.
pub fn custom_material_wgsl_source(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    Ok(reflect_wgsl(
        source,
        MaterialAbi::quad(vertex_entry, fragment_entry),
        policy,
    )?
    .assemble(source))
}

/// Links WESL modules, reflects the selected authored declarations, and returns WGSL
/// ready for backend compilation with Fret's material ABI. All submitted modules and
/// their input bytes count toward the policy before composition.
pub fn admit_material_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    reflect_wesl(
        modules,
        entry_module,
        features,
        MaterialAbi::quad(vertex_entry, fragment_entry),
        policy,
    )
}

/// Reflects an authored backdrop-sampling WGSL material against the policy before
/// backend compilation. Fret owns group 0 (frame globals and instances) and group 1
/// (backdrop textures, sampler, and parameters). Authors may use groups 2 through 3
/// on the portable tier or 2 through 7 on the native tier, subject to policy.
pub fn admit_backdrop_material_wgsl(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialShaderReflection, MaterialAdmissionError> {
    Ok(reflect_wgsl(
        source,
        MaterialAbi::quad_backdrop(vertex_entry, fragment_entry),
        policy,
    )?
    .reflection)
}

/// Admits authored backdrop-sampling WGSL and assembles the module with
/// [`QUAD_BACKDROP_SHADER_PRELUDE`] for backend compilation. Leading WGSL directives
/// precede the material ABI. Payload annotations are consumed by reflection and
/// omitted from the compiled module.
pub fn custom_backdrop_material_wgsl_source(
    source: &str,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    Ok(reflect_wgsl(
        source,
        MaterialAbi::quad_backdrop(vertex_entry, fragment_entry),
        policy,
    )?
    .assemble(source))
}

/// Links WESL modules for a backdrop-sampling material, reflects the selected authored
/// declarations, and returns WGSL ready for backend compilation with
/// [`QUAD_BACKDROP_SHADER_PRELUDE`]. The `fret::prelude` module exposes the backdrop
/// bindings and helpers in addition to the quad material ABI.
pub fn admit_backdrop_material_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    vertex_entry: &str,
    fragment_entry: &str,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    reflect_wesl(
        modules,
        entry_module,
        features,
        MaterialAbi::quad_backdrop(vertex_entry, fragment_entry),
        policy,
    )
}

fn reflect_wesl(
    modules: &[ShaderModuleSource<'_>],
    entry_module: &str,
    features: ShaderFeatureFlags<'_>,
    abi: MaterialAbi<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<(String, MaterialShaderReflection), MaterialAdmissionError> {
    check_material_module_count(modules.len(), policy)?;
    let source_bytes = modules.iter().fold(0_usize, |bytes, module| {
        bytes.saturating_add(module.source.len())
    });
    check_material_source_bytes(source_bytes, policy)?;
    let authored =
        ShaderComposer::new(modules).compose_source(entry_module, features, false, abi.prelude)?;
    let material = reflect_material_source(&authored, abi, source_bytes, policy)?;
    Ok(material.assemble(&authored))
}

fn check_material_module_count(
    count: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<(), MaterialAdmissionError> {
    if count > policy.max_module_count {
        return Err(MaterialAdmissionError::TooManyModules {
            count,
            limit: policy.max_module_count,
        });
    }
    Ok(())
}

fn check_material_source_bytes(
    bytes: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<(), MaterialAdmissionError> {
    if bytes > policy.max_source_bytes {
        return Err(MaterialAdmissionError::SourceTooLarge {
            bytes,
            limit: policy.max_source_bytes,
        });
    }
    Ok(())
}

const MATERIAL_SOURCE: &str = "<material>";

fn material_syntax(token: ShaderToken<'_>, expected: &'static str) -> MaterialAdmissionError {
    ShaderComposeError::Syntax {
        module: MATERIAL_SOURCE.into(),
        offset: token.offset,
        expected,
    }
    .into()
}

struct ReflectedMaterialSource {
    prelude: &'static str,
    reflection: MaterialShaderReflection,
    directive_end: usize,
    payload_attributes: Vec<Range<usize>>,
}

impl ReflectedMaterialSource {
    fn assemble(self, source: &str) -> (String, MaterialShaderReflection) {
        let mut shader = String::with_capacity(source.len() + self.prelude.len());
        let mut prelude_at = self.directive_end;
        let mut cursor = 0;
        for attribute in self.payload_attributes {
            shader.push_str(&source[cursor..attribute.start]);
            shader.push(' ');
            if attribute.end <= self.directive_end {
                prelude_at -= attribute.len() - 1;
            }
            cursor = attribute.end;
        }
        shader.push_str(&source[cursor..]);
        shader.insert_str(prelude_at, self.prelude);
        (shader, self.reflection)
    }
}

#[derive(Default)]
struct MaterialDeclarationAttributes {
    group: Option<u32>,
    binding: Option<u32>,
    vertex: bool,
    fragment: bool,
}

struct ParsedMaterialItem<'a> {
    tokens: Range<usize>,
    symbol: Option<&'a str>,
    is_fragment_entry: bool,
}

fn glyph_signature(tokens: &[ShaderToken<'_>]) -> bool {
    let mut signature = tokens
        .iter()
        .take_while(|token| token.text != "{")
        .map(|token| token.text)
        .skip(3)
        .peekable();
    if !signature
        .next()
        .and_then(|name| name.chars().next())
        .is_some_and(shader_identifier_start)
        || signature.next() != Some(":")
        || signature.next() != Some("GlyphMaterialInput")
    {
        return false;
    }
    signature.next_if_eq(&",");
    if signature.next() != Some(")")
        || signature.next() != Some("-")
        || signature.next() != Some(">")
    {
        return false;
    }
    signature.clone().eq(["vec4", "<", "f32", ">"]) || signature.eq(["vec4f"])
}

fn reflect_material_source(
    source: &str,
    abi: MaterialAbi<'_>,
    source_bytes: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<ReflectedMaterialSource, MaterialAdmissionError> {
    let MaterialAbi {
        vertex_entry,
        fragment_entry,
        reserved_groups,
        is_glyph: glyph,
        prelude,
    } = abi;
    let max_group = policy.max_group.min(
        reserved_groups
            .saturating_sub(1)
            .saturating_add(policy.max_extra_bind_groups),
    );
    let mut parser = ShaderParser::new(MATERIAL_SOURCE, source)?;
    for token in &parser.tokens {
        let name = token.text;
        if glyph
            && (matches!(
                name,
                "atlas"
                    | "distance_atlas"
                    | "atlas_sampler"
                    | "vs_main"
                    | "fs_main"
                    | "fs_distance"
            ) || name.starts_with("Fret")
                || name.starts_with("fret_")
                    && !matches!(name, "fret_glyph_material" | "fret_glyph_payload_vec4"))
        {
            return Err(MaterialAdmissionError::ReservedGlyphIdentifier(name.into()));
        }
        if name == "binding_array" && !policy.allow_binding_arrays() {
            return Err(MaterialAdmissionError::BindingArraysDisallowed);
        }
    }
    let mut pending_bindings = BTreeMap::new();
    let mut parsed_items = Vec::new();
    let mut group_counts = [0; MAX_NATIVE_MATERIAL_GROUP as usize];
    let mut payload_fields = Vec::new();
    let mut payload_attributes = Vec::new();
    let mut usage = MaterialShaderUsage::default();
    let mut leading_directives = true;
    let mut directive_end = 0;
    let mut found_vertex = glyph;
    let mut found_fragment = false;

    while parser.peek().is_some() {
        if parser.take(";") {
            leading_directives = false;
            continue;
        }
        let mut attrs = MaterialDeclarationAttributes::default();
        while parser.take("@") {
            let start = parser.cursor - 1;
            let (name, args) = parser.attribute()?;
            let token = parser.tokens[start + 1];
            let args = &parser.tokens[args];
            match name {
                "vertex" | "fragment" | "compute" if glyph => {
                    return Err(material_syntax(
                        token,
                        "a managed glyph function without a shader stage",
                    ));
                }
                "vertex" => attrs.vertex = parser.cursor == start + 2,
                "fragment" => attrs.fragment = parser.cursor == start + 2,
                "group" | "binding" => {
                    let pair = if name == "group" {
                        &mut attrs.group
                    } else {
                        &mut attrs.binding
                    };
                    let value = match trim_token_comma(args) {
                        [value] => shader_u32(value.text),
                        _ => None,
                    }
                    .ok_or_else(|| {
                        material_syntax(token, "a nonnegative integer binding coordinate")
                    })?;
                    if pair.replace(value).is_some() {
                        return Err(material_syntax(
                            token,
                            "one attribute per binding coordinate",
                        ));
                    }
                }
                "payload" => {
                    let field = reflect_payload_field(args, token, policy)?;
                    let first_word = field.offset_bytes as usize / PAYLOAD_WORD_BYTES;
                    let word_count = field.size_bytes as usize / PAYLOAD_WORD_BYTES;
                    usage.payload_words |= (((1_u32 << word_count) - 1) << first_word) as u16;
                    payload_fields.push(field);
                    payload_attributes
                        .push(parser.tokens[start].offset..parser.tokens[parser.cursor - 1].end());
                }
                _ => {}
            }
        }
        let item = parser.declaration(parser.cursor)?;
        let tokens = &parser.tokens[item.tokens.clone()];
        let kind = tokens[0];
        if kind.text == "enable" {
            let args = trim_token_comma(&tokens[1..tokens.len() - 1]);
            if args.len().is_multiple_of(2) {
                return Err(material_syntax(
                    kind,
                    "a comma-separated list of shader extensions",
                ));
            }
            for (i, &arg) in args.iter().enumerate() {
                if i % 2 == 1 {
                    if arg.text != "," {
                        return Err(material_syntax(arg, "a comma between shader extensions"));
                    }
                    continue;
                }
                match arg.text {
                    "f16" if policy.allow_f16() => {}
                    "subgroups" if policy.allow_subgroups() => {}
                    extension => {
                        return Err(MaterialAdmissionError::ExtensionDisallowed(
                            extension.into(),
                        ));
                    }
                }
            }
        }
        leading_directives &= item.directive;
        if leading_directives {
            directive_end = tokens.last().map_or(directive_end, |token| token.end());
        }
        let mut is_fragment_entry = false;
        if let Some(name) = item.symbol {
            if glyph && matches!(name, "GlyphMaterialInput" | "fret_glyph_payload_vec4") {
                return Err(material_syntax(
                    kind,
                    "a name outside the managed glyph prelude",
                ));
            }
            if glyph && name == fragment_entry {
                if found_fragment
                    || kind.text != "fn"
                    || tokens.get(2).is_none_or(|t| t.text != "(")
                    || !glyph_signature(tokens)
                {
                    return Err(material_syntax(
                        kind,
                        "one fn fret_glyph_material(input: GlyphMaterialInput) -> vec4<f32>",
                    ));
                }
                found_fragment = true;
                is_fragment_entry = true;
            } else if kind.text == "fn" && tokens.get(2).is_some_and(|token| token.text == "(") {
                found_vertex |= attrs.vertex && name == vertex_entry;
                if attrs.fragment && name == fragment_entry {
                    found_fragment = true;
                    is_fragment_entry = true;
                }
            }
        }
        if attrs.group.is_some() || attrs.binding.is_some() {
            let (Some(group), Some(binding), Some(name), "var") =
                (attrs.group, attrs.binding, item.symbol, kind.text)
            else {
                return Err(material_syntax(
                    kind,
                    "both group and binding attributes on a module variable",
                ));
            };
            if group == 0 {
                return Err(MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding });
            }
            if group < reserved_groups {
                return Err(if glyph {
                    MaterialAdmissionError::ForbiddenGlyphAtlasDeclaration { binding }
                } else {
                    MaterialAdmissionError::ForbiddenBackdropGroupDeclaration { binding }
                });
            }
            if group > max_group {
                return Err(MaterialAdmissionError::BindGroupOutOfRange { group, max_group });
            }
            if pending_bindings
                .insert((group, binding), (name, item.tokens.clone()))
                .is_some()
            {
                return Err(MaterialAdmissionError::DuplicateBinding { group, binding });
            }
            let count = &mut group_counts[(group - reserved_groups) as usize];
            *count += 1;
            if *count > policy.max_bindings_per_group {
                return Err(MaterialAdmissionError::TooManyBindingsInGroup {
                    group,
                    count: *count,
                    limit: policy.max_bindings_per_group,
                });
            }
        }
        parsed_items.push(ParsedMaterialItem {
            tokens: item.tokens,
            symbol: item.symbol,
            is_fragment_entry,
        });
    }

    let mut aliases = BTreeMap::new();
    for item in &parsed_items {
        let tokens = &parser.tokens[item.tokens.clone()];
        if tokens[0].text == "alias" {
            let [kind, name, equals, ty @ .., _] = tokens else {
                return Err(material_syntax(tokens[0], "an alias type"));
            };
            if equals.text != "=" || ty.is_empty() || aliases.insert(name.text, ty).is_some() {
                return Err(material_syntax(*kind, "one explicit type per alias"));
            }
        }
    }
    let type_env = MaterialTypeEnv::collect(&parser.tokens, &parsed_items, &aliases);
    let mut fn_callees: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut fragment_callees: BTreeSet<&str> = BTreeSet::new();
    for item in &parsed_items {
        let tokens = &parser.tokens[item.tokens.clone()];
        usage.scan(tokens, &type_env, policy, glyph)?;
        if tokens.first().is_some_and(|token| token.text == "fn")
            && tokens.get(2).is_some_and(|token| token.text == "(")
            && let Some(body_start) = tokens.iter().position(|token| token.text == "{")
        {
            let callees = collect_function_callees(&tokens[body_start + 1..]);
            if item.is_fragment_entry {
                fragment_callees.extend(callees);
            } else if let Some(name) = item.symbol {
                fn_callees.entry(name).or_default().extend(callees);
            }
        }
    }

    for (found, stage, expected) in [
        (found_vertex, "vertex", vertex_entry),
        (
            found_fragment,
            if glyph { "glyph" } else { "fragment" },
            fragment_entry,
        ),
    ] {
        if !found {
            return Err(MaterialAdmissionError::MissingEntryPoint {
                stage,
                expected: expected.into(),
            });
        }
    }
    let uses_fret_clip_coverage = reaches_clip_coverage(&fragment_callees, &fn_callees);
    let extra_bind_group_count = pending_bindings
        .last_key_value()
        .map_or(0, |(&(group, _), _)| {
            group.saturating_add(1).saturating_sub(reserved_groups)
        });
    let mut counts = MaterialResourceCounts::default();
    let mut bindings = Vec::with_capacity(pending_bindings.len());
    for ((group, binding), (name, tokens)) in pending_bindings {
        let summary = material_binding_summary(&parser.tokens[tokens], &aliases, policy)?;
        counts.add(summary, policy)?;
        bindings.push(MaterialBindingReflection {
            group,
            binding,
            summary,
            name: name.into(),
        });
    }
    Ok(ReflectedMaterialSource {
        prelude,
        directive_end,
        payload_attributes,
        reflection: MaterialShaderReflection {
            digest: MaterialShaderDigest::from_source(
                source,
                vertex_entry,
                fragment_entry,
                extra_bind_group_count,
            ),
            vertex_entry: vertex_entry.into(),
            fragment_entry: fragment_entry.into(),
            bindings,
            payload_fields,
            extra_bind_group_count,
            texture_binding_count: counts.textures,
            sampler_binding_count: counts.samplers,
            statement_complexity: usage.complexity,
            source_bytes,
            uses_fret_clip_coverage,
            payload_words_referenced: usage.payload_words,
        },
    })
}

fn find_matching_delimiter(
    tokens: &[ShaderToken<'_>],
    open_idx: usize,
    open: &str,
    close: &str,
) -> Option<usize> {
    let mut depth = 0_usize;
    for (idx, token) in tokens.iter().enumerate().skip(open_idx) {
        if token.text == open {
            depth += 1;
        } else if token.text == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

fn find_type_end(tokens: &[ShaderToken<'_>], start: usize) -> usize {
    let mut angle = 0_usize;
    let mut paren = 0_usize;
    let mut bracket = 0_usize;
    for (idx, token) in tokens.iter().enumerate().skip(start) {
        match token.text {
            "<" => angle += 1,
            ">" => angle = angle.saturating_sub(1),
            "(" => paren += 1,
            ")" if paren == 0 && angle == 0 && bracket == 0 => return idx,
            ")" => paren = paren.saturating_sub(1),
            "[" => bracket += 1,
            "]" => bracket = bracket.saturating_sub(1),
            "=" | ";" | "," if angle == 0 && paren == 0 && bracket == 0 => return idx,
            _ => {}
        }
    }
    tokens.len()
}

fn trim_token_comma<'a, 'source>(tokens: &'a [ShaderToken<'source>]) -> &'a [ShaderToken<'source>] {
    match tokens.split_last() {
        Some((last, rest)) if last.text == "," => rest,
        _ => tokens,
    }
}

fn shader_u32(text: &str) -> Option<u32> {
    let text = text.strip_suffix(['u', 'i']).unwrap_or(text);
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u32::from_str_radix(hex, 16).ok()
    } else {
        text.parse().ok()
    }
}

// Keep the entire right-hand side, including the element type and cardinality
// of an aliased binding array. All slices borrow the existing parser tokens.
type MaterialAliases<'a, 'b> = BTreeMap<&'a str, &'b [ShaderToken<'a>]>;

fn binding_type<'a, 'b>(
    mut tokens: &'b [ShaderToken<'a>],
    aliases: &MaterialAliases<'a, 'b>,
) -> Result<&'b [ShaderToken<'a>], MaterialAdmissionError> {
    for _ in 0..=aliases.len() {
        let Some(&next) = aliases.get(tokens[0].text) else {
            return Ok(tokens);
        };
        if tokens.len() != 1 {
            return Err(material_syntax(tokens[0], "an unparameterized type alias"));
        }
        tokens = next;
    }
    Err(material_syntax(
        tokens[0],
        "a binding type without an alias cycle",
    ))
}

fn material_binding_summary<'a>(
    tokens: &[ShaderToken<'a>],
    aliases: &MaterialAliases<'a, '_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialBindingSummary, MaterialAdmissionError> {
    let (address, declaration) = if tokens.get(1).is_some_and(|token| token.text == "<") {
        let close = tokens
            .iter()
            .position(|token| token.text == ">")
            .ok_or_else(|| material_syntax(tokens[0], "a binding address space"))?;
        (&tokens[2..close], &tokens[close + 1..])
    } else {
        (&[][..], &tokens[1..])
    };
    let [_, colon, ty @ .., _] = declaration else {
        return Err(material_syntax(tokens[0], "an explicit binding type"));
    };
    if colon.text != ":" || ty.is_empty() {
        return Err(material_syntax(*colon, "an explicit binding type"));
    }
    let ty = binding_type(ty, aliases)?;
    let (element, array_len) = if ty[0].text == "binding_array" {
        let invalid = || {
            material_syntax(
                ty[0],
                "binding_array<T, N> with a texture or sampler and a positive literal count",
            )
        };
        if !address.is_empty()
            || ty.get(1).is_none_or(|t| t.text != "<")
            || find_matching_delimiter(ty, 1, "<", ">") != Some(ty.len() - 1)
        {
            return Err(invalid());
        }
        let args = trim_token_comma(&ty[2..ty.len() - 1]);
        let [inner @ .., comma, len] = args else {
            return Err(invalid());
        };
        if comma.text != "," || inner.is_empty() || find_type_end(inner, 0) != inner.len() {
            return Err(invalid());
        }
        let len = shader_u32(len.text)
            .filter(|&n| n > 0)
            .ok_or_else(invalid)?;
        (binding_type(inner, aliases)?, Some(len))
    } else {
        (ty, None)
    };
    use MaterialBindingKind as Kind;
    let head = element[0];
    let kind = match address.first().map(|token| token.text) {
        Some("uniform") => Kind::UniformBuffer,
        Some("storage") if address.get(2).is_none_or(|token| token.text == "read") => {
            Kind::StorageBufferReadOnly
        }
        Some("storage") => Kind::StorageBufferReadWrite,
        None if matches!(head.text, "sampler" | "sampler_comparison") && element.len() == 1 => {
            if array_len.is_some() {
                Kind::SamplerBindingArray
            } else {
                Kind::Sampler
            }
        }
        None if head.text.starts_with("texture_") => {
            let storage = head.text.starts_with("texture_storage_");
            if storage && !policy.allow_storage_textures() {
                return Err(MaterialAdmissionError::StorageTexturesDisallowed);
            }
            if array_len.is_some() {
                if !valid_array_texture(element, aliases) {
                    return Err(material_syntax(head, "a texture binding array element"));
                }
                if storage {
                    Kind::StorageTextureBindingArray
                } else {
                    Kind::TextureBindingArray
                }
            } else if storage {
                Kind::StorageTexture
            } else {
                Kind::Texture
            }
        }
        _ => {
            return Err(material_syntax(
                head,
                "a uniform buffer, storage buffer, texture, or sampler",
            ));
        }
    };
    Ok(MaterialBindingSummary { kind, array_len })
}

fn valid_array_texture<'a>(tokens: &[ShaderToken<'a>], aliases: &MaterialAliases<'a, '_>) -> bool {
    match tokens[0].text {
        "texture_depth_2d"
        | "texture_depth_2d_array"
        | "texture_depth_cube"
        | "texture_depth_cube_array"
        | "texture_depth_multisampled_2d"
        | "texture_external" => tokens.len() == 1,
        "texture_1d"
        | "texture_2d"
        | "texture_2d_array"
        | "texture_3d"
        | "texture_cube"
        | "texture_cube_array"
        | "texture_multisampled_2d" => {
            matches!(tokens, [_, open, _, close] if open.text == "<" && close.text == ">")
                && binding_type(&tokens[2..3], aliases)
                    .is_ok_and(|ty| ty.len() == 1 && matches!(ty[0].text, "f32" | "i32" | "u32"))
        }
        "texture_storage_1d"
        | "texture_storage_2d"
        | "texture_storage_2d_array"
        | "texture_storage_3d" => {
            matches!(tokens,[_,open,_,comma,_,close] if open.text=="<" && comma.text=="," && close.text==">")
        }
        _ => false,
    }
}

#[derive(Default)]
struct MaterialResourceCounts {
    textures: u32,
    samplers: u32,
    storage_buffers: u32,
    uniform_buffers: u32,
}

impl MaterialResourceCounts {
    fn add(
        &mut self,
        summary: MaterialBindingSummary,
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(), MaterialAdmissionError> {
        use MaterialBindingKind as Kind;
        let (resource, count, limit) = match summary.kind {
            Kind::StorageBufferReadWrite if !policy.allow_read_write_storage => {
                return Err(MaterialAdmissionError::ReadWriteStorageDisallowed);
            }
            Kind::Texture
            | Kind::StorageTexture
            | Kind::TextureBindingArray
            | Kind::StorageTextureBindingArray => {
                ("texture", &mut self.textures, policy.max_texture_bindings)
            }
            Kind::Sampler | Kind::SamplerBindingArray => {
                ("sampler", &mut self.samplers, policy.max_sampler_bindings)
            }
            Kind::UniformBuffer => (
                "uniform buffer",
                &mut self.uniform_buffers,
                policy.max_uniform_buffer_bindings,
            ),
            Kind::StorageBufferReadOnly | Kind::StorageBufferReadWrite => (
                "storage buffer",
                &mut self.storage_buffers,
                policy.max_storage_buffer_bindings,
            ),
        };
        *count = count.saturating_add(summary.array_len.unwrap_or(1));
        if *count > limit {
            return Err(MaterialAdmissionError::ResourceBudgetExceeded {
                resource,
                count: *count,
                limit,
            });
        }
        Ok(())
    }
}

fn reflect_payload_field(
    args: &[ShaderToken<'_>],
    attribute: ShaderToken<'_>,
    policy: &MaterialAdmissionPolicy,
) -> Result<MaterialPayloadFieldReflection, MaterialAdmissionError> {
    let syntax = || {
        material_syntax(
            attribute,
            "@payload(name, offset_bytes, size_bytes) with whole payload words",
        )
    };
    let [name, first_comma, offset, second_comma, size] = trim_token_comma(args) else {
        return Err(syntax());
    };
    if !name.text.starts_with(shader_identifier_start)
        || first_comma.text != ","
        || second_comma.text != ","
    {
        return Err(syntax());
    }
    let offset_bytes = shader_u32(offset.text).ok_or_else(syntax)?;
    let size_bytes = shader_u32(size.text).ok_or_else(syntax)?;
    let word_bytes = PAYLOAD_WORD_BYTES as u32;
    if size_bytes == 0
        || !size_bytes.is_multiple_of(word_bytes)
        || !offset_bytes.is_multiple_of(word_bytes)
    {
        return Err(syntax());
    }
    check_payload_extent(
        (offset_bytes as usize).saturating_add(size_bytes as usize),
        policy,
    )?;
    Ok(MaterialPayloadFieldReflection {
        name: name.text.into(),
        offset_bytes,
        size_bytes,
    })
}

fn check_payload_extent(
    accessed_bytes: usize,
    policy: &MaterialAdmissionPolicy,
) -> Result<(), MaterialAdmissionError> {
    if accessed_bytes > policy.max_payload_bytes {
        return Err(MaterialAdmissionError::PayloadOutOfRange {
            accessed_bytes,
            limit: policy.max_payload_bytes,
        });
    }
    Ok(())
}
