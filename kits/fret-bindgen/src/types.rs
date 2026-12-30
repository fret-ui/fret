use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

use fret_data::{ValueKind, patch::CompiledModule, runtime::FretBundle};

use crate::{BindingManifest, Error, RustEdition, default_identifier, type_identifier, unique};

pub(crate) mod payload;

use payload::{Field, Payload, decode_fields, field_pattern};

const VALUE: &str = "::fret_data::UiValue";
const OPTION: &str = "::core::option::Option";

#[derive(Clone, Debug)]
pub(super) struct Codec {
    pub rust: String,
    pub signature: String,
    index: usize,
    wire: bool,
}

impl Codec {
    pub fn abi_signature(&self) -> String {
        format!("{} [{}]", self.rust, self.signature)
    }

    pub fn encode(&self) -> String {
        self.encoder("false")
    }

    pub fn encode_wire(&self) -> String {
        self.encoder("true")
    }

    fn encoder(&self, wire: &str) -> String {
        self.function("encode", wire)
    }

    pub fn decode(&self) -> String {
        self.decoder("false")
    }

    pub fn storage_eq(&self) -> String {
        format!("fret_storage_eq_{}", self.index)
    }

    pub(super) fn decoder(&self, wire: &str) -> String {
        self.function("decode", wire)
    }

    fn function(&self, operation: &str, wire: &str) -> String {
        let name = format!("fret_{operation}_{}", self.index);
        if self.wire {
            format!("{name}::<{wire}>")
        } else {
            name
        }
    }
}

impl AsRef<str> for Codec {
    fn as_ref(&self) -> &str {
        &self.rust
    }
}

pub(super) struct Codecs<'a> {
    compiled: &'a CompiledModule,
    bundle: &'a FretBundle,
    edition: RustEdition,
    names: BTreeSet<String>,
    types: BTreeMap<u16, Codec>,
    next_index: usize,
    signatures: BTreeMap<String, String>,
    code: String,
    comparisons: BTreeMap<usize, (String, Vec<usize>)>,
}

impl<'a> Codecs<'a> {
    pub fn new(compiled: &'a CompiledModule, bundle: &'a FretBundle, edition: RustEdition) -> Self {
        Self {
            compiled,
            bundle,
            edition,
            names: [
                "WriteIntent",
                "MountedPaths",
                "RootPort",
                "ReceiptBackend",
                "WriteHandler",
                "Result",
                "Ok",
                "Err",
                "Action",
                "Actions",
                "Bindings",
                "Entries",
                "EntryPort",
                "EntryPortKind",
                "HostSchemaHash",
                "Paths",
                "PathWriter",
                "ReadKey",
                "ReadSchemaPath",
                "SchemaMismatch",
                "SchemaPath",
                "ViewModel",
                "ViewModelState",
                "ViewModelSyncError",
                "VirtualSliceOracle",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            types: BTreeMap::new(),
            next_index: 0,
            signatures: BTreeMap::new(),
            code: String::new(),
            comparisons: BTreeMap::new(),
        }
    }

    pub fn finish(
        mut self,
        manifest: &mut BindingManifest,
        paths: &[crate::paths::PathHandle],
    ) -> String {
        let mut pending: Vec<_> = paths
            .iter()
            .filter_map(|path| match &path.ty {
                crate::paths::PathType::Schema(codec) => Some(codec.index),
                crate::paths::PathType::Stored(_) => None,
            })
            .collect();
        let mut used = BTreeMap::new();
        while let Some(index) = pending.pop() {
            if let Some((body, children)) = self.comparisons.remove(&index) {
                used.insert(index, body);
                pending.extend(children);
            }
        }
        for body in used.into_values() {
            self.code.push_str(&body);
        }
        manifest.type_signatures = self.signatures;
        self.code
    }

    fn compare<'b>(
        &mut self,
        codec: &Codec,
        body: &str,
        children: impl IntoIterator<Item = &'b Codec>,
    ) {
        let name = codec.storage_eq();
        let slice = codec
            .rust
            .strip_prefix("::std::vec::Vec<")
            .and_then(|element| element.strip_suffix('>'))
            .map(|element| format!("[{element}]"));
        let rust = slice.as_deref().unwrap_or(&codec.rust);
        let mut code =
            format!("\nfn {name}(left: &{rust}, right: &{rust}) -> ::core::primitive::bool {{\n");
        for line in body.lines() {
            let _ = writeln!(code, "    {line}");
        }
        code.push_str("}\n");
        self.comparisons.insert(
            codec.index,
            (
                code,
                children.into_iter().map(|child| child.index).collect(),
            ),
        );
    }

    fn compare_scalar(&mut self, codec: &Codec) {
        self.compare(
            codec,
            &format!(
                "<{} as ::fret_data::UiValueCodec>::storage_eq(left, right)",
                codec.rust
            ),
            [],
        );
    }

    pub fn scalar_kind(&self, id: u16) -> Option<ValueKind> {
        let view = self.compiled.binding_type(id)?;
        if view.nonnull.is_some() {
            return None;
        }
        view.scalar.or(match id {
            6 | 20 => Some(ValueKind::Length),
            9 => Some(ValueKind::Color),
            14 | 16..=19 => Some(ValueKind::U64),
            _ => None,
        })
    }

    pub fn payload(&mut self, ty: Option<u16>, hint: &str) -> Result<Payload<Codec>, Error> {
        let Some(id) = ty else {
            return Ok(Payload::Unit);
        };
        let view = self
            .compiled
            .binding_type(id)
            .ok_or(Error::InvalidHostMetadata("payload type"))?;
        if let Some((fields, true)) = view.fields()
            && view.nonnull.is_none()
        {
            return self.fields(fields, hint).map(Payload::NamedFields);
        }
        let ty = self.codec(id, hint)?;
        let source_type = ty.signature.clone();
        Ok(Payload::Tuple { ty, source_type })
    }

    pub fn checked_path(
        &mut self,
        base: u16,
        nullable: bool,
        rust: String,
    ) -> Result<Codec, Error> {
        let schema = self.codec(base, "")?;
        let validate = schema.decode();
        let storage = format!("<{rust} as ::fret_data::UiValueCodec>");
        // The wire codec also accepts text and numbers. Extern handles use the stored variant.
        let check_kind = if schema.rust == scalar_rust(ValueKind::Length) {
            format!("let {VALUE}::Length(_) = value else {{ return {OPTION}::None }};\n")
        } else {
            String::new()
        };
        let encode = format!(
            "let value = {storage}::encode(value)?;\n{check_kind}{validate}(&value)?;\n{OPTION}::Some(value)"
        );
        let decode = format!("{check_kind}{validate}(value)?;\n{storage}::decode(value)");
        let codec = self.allocate(rust, schema.signature, false);
        self.render_codec(&codec, &encode, &decode);
        self.compare_scalar(&codec);
        Ok(if nullable {
            self.nullable(&codec)
        } else {
            codec
        })
    }

    pub fn override_codec(&mut self, ty: &str) -> Codec {
        let codec = self.allocate(ty.into(), ty.into(), false);
        let storage = format!("<{ty} as ::fret_data::UiValueCodec>");
        self.render_codec(
            &codec,
            &format!("{storage}::encode(value)"),
            &format!("{storage}::decode(value)"),
        );
        self.compare_scalar(&codec);
        codec
    }
    pub fn supports_secret(&self, id: u16, seen: &mut BTreeSet<u16>) -> bool {
        if !seen.insert(id) {
            return true;
        }
        let Some(view) = self.compiled.binding_type(id) else {
            return false;
        };
        if view.kind() == Some(fret_data::blueprint::type_table::NominalTypeKind::SecretWrap) {
            return matches!(view.child_type(0), Some(1 | 2 | 11));
        }
        (0..view.child_count().unwrap_or(0)).all(|i| {
            view.child_type(i)
                .is_none_or(|child| self.supports_secret(child, seen))
        })
    }

    pub fn codec(&mut self, id: u16, hint: &str) -> Result<Codec, Error> {
        if let Some(codec) = self.types.get(&id) {
            return Ok(codec.clone());
        }
        let view = self
            .compiled
            .binding_type(id)
            .ok_or(Error::InvalidHostMetadata("public type"))?;
        if let Some(base) = view.nonnull {
            let inner = self.codec(base, hint)?;
            let codec = self.nullable(&inner);
            self.types.insert(id, codec.clone());
            return Ok(codec);
        }
        if view.kind() == Some(fret_data::blueprint::type_table::NominalTypeKind::SecretWrap) {
            let inner = view
                .child_type(0)
                .ok_or(Error::InvalidHostMetadata("secret"))?;
            let ty = match inner {
                1 => "::core::primitive::i64",
                2 => "::core::primitive::u64",
                11 => "::std::string::String",
                _ => return Err(Error::InvalidHostMetadata("unsupported secret leaf")),
            };
            let rust = format!("::fret_data::Secret<{ty}>");
            let exposed = if inner == 11 {
                "::core::clone::Clone::clone(value.expose_secret())"
            } else {
                "*value.expose_secret()"
            };
            let codec=self.emit(id,rust,format!("Secret<{}>",primitive_name(inner)),false,
             &format!("<{ty} as ::fret_data::UiValueCodec>::encode({exposed})"),
             &format!("<{ty} as ::fret_data::UiValueCodec>::decode(value).map(::fret_data::Secret::new)"));
            self.compare(&codec, "left.expose_secret() == right.expose_secret()", []);
            return Ok(codec);
        }
        if view.kind() == Some(fret_data::blueprint::type_table::NominalTypeKind::KeyedTable) {
            let codec = self.emit(id, "::fret_data::KeyedTableId".into(), "KeyedTable".into(), false,
                &format!("{OPTION}::Some({VALUE}::U64(value.get()))"),
                &format!("let {VALUE}::U64(id) = value else {{ return {OPTION}::None }};\n::fret_data::KeyedTableId::from_raw(*id)"));
            self.compare(&codec, "left == right", []);
            return Ok(codec);
        }
        if let Some(kind) = self.scalar_kind(id) {
            let rust = scalar_rust(kind);
            let signature = primitive_name(id);
            let codec = format!("<{rust} as ::fret_data::UiValueCodec>");
            let (encode, decode) = if kind == ValueKind::Length {
                length_codec(id == 20)
            } else if kind == ValueKind::Color {
                (
                    format!("if WIRE {{ {OPTION}::None }} else {{ {codec}::encode(value) }}"),
                    format!("{codec}::decode(value)"),
                )
            } else if id == 4 {
                (
                    format!(
                        "(value.is_finite() && (0.0..=1.0).contains(&value)).then_some({VALUE}::F64(value))"
                    ),
                    format!(
                        "match value {{\n    {VALUE}::F64(value) if value.is_finite() && (0.0..=1.0).contains(value) => {OPTION}::Some(*value),\n    {VALUE}::I64(value @ 0..=1) => {OPTION}::Some(*value as {rust}),\n    _ => {OPTION}::None,\n}}"
                    ),
                )
            } else if id == 5 {
                (
                    format!("(value.is_finite() && value >= 0.0).then_some({VALUE}::F64(value))"),
                    format!(
                        "match value {{\n    {VALUE}::F64(value) if value.is_finite() && *value >= 0.0 => {OPTION}::Some(*value),\n    {VALUE}::I64(value) if *value >= 0 && value.unsigned_abs() <= ::fret_data::MAX_EXACT_INTEGER => {OPTION}::Some(*value as {rust}),\n    _ => {OPTION}::None,\n}}"
                    ),
                )
            } else if kind == ValueKind::F64 {
                (
                    format!("value.is_finite().then_some({VALUE}::F64(value))"),
                    format!(
                        "match value {{\n    {VALUE}::F64(value) if value.is_finite() => {OPTION}::Some(*value),\n    {VALUE}::I64(value) if value.unsigned_abs() <= ::fret_data::MAX_EXACT_INTEGER => {OPTION}::Some(*value as {rust}),\n    _ => {OPTION}::None,\n}}"
                    ),
                )
            } else {
                (
                    format!("{codec}::encode(value)"),
                    format!("{codec}::decode(value)"),
                )
            };
            let codec = self.emit(
                id,
                rust.to_owned(),
                signature.to_owned(),
                matches!(kind, ValueKind::Length | ValueKind::Color),
                &encode,
                &decode,
            );
            self.compare_scalar(&codec);
            return Ok(codec);
        }
        if let Some((authored, cases)) = view.cases() {
            let source = authored
                .rsplit("::")
                .next()
                .filter(|name| !name.is_empty())
                .unwrap_or(hint);
            let name = self.nominal_name(source);
            let codec = self.reserve(id, name.clone(), name.clone(), true);
            self.render_enum(&codec, cases, self.bundle.taint(id) != Some(0))?;
            return Ok(codec);
        }
        if let Some(list_id) = view.virtual_adapter_list() {
            let elem_id = self
                .compiled
                .binding_type(list_id)
                .and_then(|list| list.element())
                .ok_or(Error::InvalidHostMetadata("virtual adapter element"))?;
            let elem_hint = self
                .compiled
                .binding_type(elem_id)
                .and_then(|elem| {
                    elem.name()
                        .and_then(|name| name.rsplit("::").next())
                        .filter(|name| !name.is_empty())
                        .map(str::to_owned)
                })
                .unwrap_or_else(|| hint.to_owned());
            let elem = self.codec(elem_id, &elem_hint)?;
            let codec = self.emit(
                id,
                VALUE.to_owned(),
                format!("VirtualAdapter<{}>", elem.signature),
                false,
                &format!("{OPTION}::Some(value)"),
                &format!("{OPTION}::Some(::core::clone::Clone::clone(value))"),
            );
            self.compare(&codec, "left == right", []);
            return Ok(codec);
        }
        if let Some((fields, _)) = view.fields() {
            let source = view
                .name()
                .and_then(|name| name.rsplit("::").next())
                .filter(|name| !name.is_empty())
                .unwrap_or(hint);
            let name = self.nominal_name(source);
            let codec = self.reserve(id, name.clone(), name, true);
            self.render_record(&codec, fields, self.bundle.taint(id) != Some(0))?;
            return Ok(codec);
        }
        if let Some(element) = view.element() {
            let elem = self.codec(element, hint)?;
            let rust = format!("::std::vec::Vec<{}>", elem.rust);
            let signature = format!("List<{}>", elem.signature);
            let encode = format!(
                "let values = value.into_iter().map({}).collect::<{OPTION}<::std::vec::Vec<_>>>()?;\n{OPTION}::Some({VALUE}::List(values.into()))",
                elem.encoder("WIRE"),
            );
            let decode = format!(
                "let {VALUE}::List(values) = value else {{ return {OPTION}::None }};\nvalues.iter().map({}).collect()",
                elem.decoder("WIRE")
            );
            let codec = self.emit(id, rust, signature, elem.wire, &encode, &decode);
            self.compare(&codec, &format!("left.len() == right.len() && left.iter().zip(right).all(|(left, right)| {}(left, right))", elem.storage_eq()), [&elem]);
            return Ok(codec);
        }
        if let Some(count) = self.bundle.child_count(id) {
            let mut codecs = Vec::with_capacity(count.into());
            for slot in 0..count {
                let child = self
                    .bundle
                    .child_type(id, slot)
                    .ok_or(Error::InvalidHostMetadata("tuple"))?;
                codecs.push(self.codec(child, &format!("{hint}_{slot}"))?);
            }
            return Ok(self.render_tuple(id, hint, &codecs));
        }
        let codec = self.emit(
            id,
            VALUE.to_owned(),
            primitive_name(id).to_owned(),
            false,
            &format!("{OPTION}::Some(value)"),
            &format!("{OPTION}::Some(::core::clone::Clone::clone(value))"),
        );
        self.compare(&codec, "left == right", []);
        Ok(codec)
    }

    fn render_tuple(&mut self, id: u16, hint: &str, children: &[Codec]) -> Codec {
        const MAX_NATIVE_TUPLE_FIELDS: usize = 12;
        let count = children.len();
        let named = count > MAX_NATIVE_TUPLE_FIELDS;
        let mut rust = if named {
            self.nominal_name(&format!("{hint}_tuple"))
        } else {
            String::from("(")
        };
        let mut signature = String::from("(");
        let mut members = String::new();
        let mut comparisons = Vec::with_capacity(count);
        let mut encode = format!("{OPTION}::Some({VALUE}::List([");
        let mut decode = format!(
            "let {VALUE}::List(fields) = value else {{ return {OPTION}::None }};\nif fields.len() != {count} {{ return {OPTION}::None; }}\n{OPTION}::Some("
        );
        if named {
            let _ = writeln!(
                self.code,
                "\n#[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::cmp::PartialEq)]\npub struct {rust} {{"
            );
            let _ = write!(decode, "{rust} {{ ");
        } else {
            decode.push('(');
        }
        for (index, child) in children.iter().enumerate() {
            let _ = write!(signature, "{}, ", child.signature);
            let member = if named {
                let field = format!("field_{index}");
                let _ = writeln!(self.code, "    pub {field}: {},", child.rust);
                let _ = writeln!(members, "{field}={}", child.abi_signature());
                let _ = write!(decode, "{field}: ");
                field
            } else {
                let _ = write!(rust, "{}, ", child.rust);
                index.to_string()
            };
            let _ = write!(encode, "{}(value.{member})?, ", child.encoder("WIRE"));
            let _ = write!(decode, "{}(&fields[{index}])?, ", child.decoder("WIRE"));
            comparisons.push(format!(
                "{}(&left.{member}, &right.{member})",
                child.storage_eq()
            ));
        }
        signature.push(')');
        if named {
            self.code.push_str("}\n");
            decode.push_str("})");
            self.signatures
                .insert(rust.clone(), format!("tuple {signature}\n{members}"));
        } else {
            rust.push(')');
            decode.push_str("))");
            if count == MAX_NATIVE_TUPLE_FIELDS {
                // Refer to the same native tuple in enclosing types and codec signatures.
                let alias = self.nominal_name(&format!("{hint}_tuple"));
                let _ = writeln!(self.code, "\npub type {alias} = {rust};");
                rust = alias;
            }
        }
        encode.push_str("].into()))");
        let codec = self.emit(
            id,
            rust,
            signature,
            children.iter().any(|codec| codec.wire),
            &encode,
            &decode,
        );
        self.compare(&codec, &conjunction(&comparisons), children);
        codec
    }

    pub fn reserve_name(&mut self, identifier: &str, source: &str) -> Result<(), Error> {
        if !self.names.insert(identifier.to_owned()) {
            return Err(Error::NameCollision {
                kind: "generated type",
                first: identifier.to_owned(),
                second: source.to_owned(),
                identifier: identifier.to_owned(),
            });
        }
        Ok(())
    }

    fn nominal_name(&mut self, hint: &str) -> String {
        let base = type_identifier(hint);
        if self.names.insert(base.clone()) {
            return base;
        }
        (2..)
            .map(|suffix| format!("{base}{suffix}"))
            .find(|name| self.names.insert(name.clone()))
            .expect("finite set of Rust names")
    }

    fn allocate(&mut self, rust: String, signature: String, wire: bool) -> Codec {
        let codec = Codec {
            rust,
            signature,
            index: self.next_index,
            wire,
        };
        self.next_index += 1;
        codec
    }

    pub fn nullable(&mut self, inner: &Codec) -> Codec {
        let rust = format!("{OPTION}<{}>", inner.rust);
        let signature = format!("{}?", inner.signature);
        let encode = format!(
            "match value {{\n    {OPTION}::Some(value) => {}(value),\n    {OPTION}::None => {OPTION}::Some({VALUE}::Null),\n}}",
            inner.encoder("WIRE"),
        );
        let decode = format!(
            "match value {{\n    {VALUE}::Null => {OPTION}::Some({OPTION}::None),\n    value => {}(value).map({OPTION}::Some),\n}}",
            inner.decoder("WIRE"),
        );
        let codec = self.allocate(rust, signature, inner.wire);
        self.render_codec(&codec, &encode, &decode);
        self.compare(&codec, &format!("match (left, right) {{\n    ({OPTION}::Some(left), {OPTION}::Some(right)) => {}(left, right),\n    ({OPTION}::None, {OPTION}::None) => true,\n    _ => false,\n}}", inner.storage_eq()), [inner]);
        codec
    }

    fn reserve(&mut self, id: u16, rust: String, signature: String, wire: bool) -> Codec {
        let codec = self.allocate(rust, signature, wire);
        self.types.insert(id, codec.clone());
        codec
    }

    fn emit(
        &mut self,
        id: u16,
        rust: String,
        signature: String,
        wire: bool,
        encode: &str,
        decode: &str,
    ) -> Codec {
        if let Some(codec) = self.types.get(&id) {
            return codec.clone();
        }
        let codec = self.reserve(id, rust, signature, wire);
        self.render_codec(&codec, encode, decode);
        codec
    }

    fn render_codec(&mut self, codec: &Codec, encode: &str, decode: &str) {
        let Codec { rust, .. } = codec;
        let generic = if codec.wire {
            "<const WIRE: ::core::primitive::bool>"
        } else {
            ""
        };
        for (name, input, output, body) in [
            (
                format!("fret_encode_{}{generic}", codec.index),
                rust.clone(),
                VALUE,
                encode,
            ),
            (
                format!("fret_decode_{}{generic}", codec.index),
                format!("&{VALUE}"),
                rust.as_str(),
                decode,
            ),
        ] {
            let _ = writeln!(
                self.code,
                "\n#[allow(dead_code)]\nfn {name}(value: {input}) -> {OPTION}<{output}> {{"
            );
            for line in body.lines() {
                let _ = writeln!(self.code, "    {line}");
            }
            self.code.push_str("}\n");
        }
    }

    fn fields(
        &mut self,
        fields: &[(String, Option<u16>)],
        hint: &str,
    ) -> Result<Vec<Field<Codec>>, Error> {
        let mut names = BTreeMap::new();
        fields
            .iter()
            .map(|(source, ty)| {
                let ident = default_identifier(source, self.edition);
                unique(&mut names, "field", source, &ident)?;
                let id = ty.ok_or(Error::InvalidHostMetadata("record field"))?;
                let ty = self.codec(id, &format!("{hint}_{source}"))?;
                let source_type = ty.signature.clone();
                Ok(Field {
                    source: source.clone(),
                    ident,
                    source_type,
                    ty,
                })
            })
            .collect()
    }

    fn render_record(
        &mut self,
        codec: &Codec,
        members: &[(String, Option<u16>)],
        secret: bool,
    ) -> Result<(), Error> {
        let rust = &codec.rust;
        let fields = self.fields(members, rust)?;
        let eq = if secret {
            ""
        } else {
            ", ::core::cmp::PartialEq"
        };
        let mut signature = String::new();
        let _ = writeln!(
            self.code,
            "\n#[derive(::core::fmt::Debug, ::core::clone::Clone{eq})]\npub struct {rust} {{"
        );
        let pattern = field_pattern(&fields);
        let mut encode = format!("let {rust} {pattern} = value;\nif WIRE {{\n");
        payload::encode_fields(&mut encode, &fields, "    ", "?");
        let _ = write!(
            encode,
            "    {OPTION}::Some({VALUE}::Object(fields.into()))\n}} else {{\n    {OPTION}::Some({VALUE}::List(["
        );
        for (index, field) in fields.iter().enumerate() {
            let _ = writeln!(self.code, "    pub {}: {},", field.ident, field.ty.rust);
            let _ = writeln!(
                signature,
                "{}:{}={}",
                field.source,
                field.ident,
                field.ty.abi_signature()
            );
            let _ = write!(encode, "{}(field_{index})?, ", field.ty.encode());
        }
        encode.push_str("].into()))\n}");
        self.code.push_str("}\n");
        let mut decode = String::new();
        if vector_record(members) {
            let width = fields.len();
            let _ = writeln!(
                decode,
                "if let (false, {VALUE}::Vec{width}(lanes)) = (WIRE, value) {{ return {OPTION}::Some({rust} {{"
            );
            for (index, field) in fields.iter().enumerate() {
                let _ = writeln!(
                    decode,
                    "    {}: {}(&{VALUE}::F64(lanes[{index}].into()))?,",
                    field.ident,
                    field.ty.decode()
                );
            }
            decode.push_str("}); }\n");
        }
        decode_fields(&mut decode, &fields, rust, "", "WIRE");
        self.signatures.insert(rust.clone(), signature);
        self.render_codec(codec, &encode, &decode);
        let comparisons = fields
            .iter()
            .map(|field| {
                format!(
                    "{}(&left.{}, &right.{})",
                    field.ty.storage_eq(),
                    field.ident,
                    field.ident
                )
            })
            .collect::<Vec<_>>();
        self.compare(
            codec,
            &conjunction(&comparisons),
            fields.iter().map(|field| &field.ty),
        );
        self.render_conversions(codec);
        Ok(())
    }

    fn render_enum(
        &mut self,
        codec: &Codec,
        cases: &[(String, Option<u16>)],
        secret: bool,
    ) -> Result<(), Error> {
        let eq = if secret {
            ""
        } else {
            ", ::core::cmp::PartialEq"
        };
        let rust = &codec.rust;
        let mut variants = BTreeMap::new();
        let cases = cases
            .iter()
            .map(|(label, ty)| {
                let variant = type_identifier(label);
                unique(&mut variants, "enum variant", label, &variant)?;
                let payload = self.payload(*ty, &format!("{rust}_{variant}"))?;
                Ok((label, variant, payload))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut signature = String::new();
        let mut encode = String::from("match value {\n");
        let mut comparison = String::from("match (left, right) {\n");
        let mut compared_children = Vec::new();
        let mut decode =
            String::from("let tag_for = |name: &::core::primitive::str| match name {\n");
        for (tag, (label, _, _)) in cases.iter().enumerate() {
            let _ = writeln!(decode, "    {label:?} => {OPTION}::Some({tag}),");
        }
        let _ = writeln!(decode, "    _ => {OPTION}::None,\n}};");
        let named = if cases
            .iter()
            .any(|(_, _, payload)| matches!(payload, Payload::NamedFields(_)))
        {
            "named"
        } else {
            "_named"
        };
        let _ = write!(
            decode,
            r#"let (tag, payload, {named}) = match value {{
    {VALUE}::U64(tag) => (*tag, {OPTION}::None, false),
    {VALUE}::List(values) => {{
        let [{VALUE}::U64(tag), payload] = values.as_ref() else {{ return {OPTION}::None }};
        (*tag, {OPTION}::Some(payload), false)
    }}
    {VALUE}::Str(name) => (tag_for(name)?, {OPTION}::None, true),
    {VALUE}::Object(fields) if fields.len() == 1 => {{
        let (name, payload) = fields.iter().next()?;
        (tag_for(name)?, {OPTION}::Some(payload), true)
    }}
    _ => return {OPTION}::None,
}};
match (tag, payload) {{
"#
        );
        let _ = writeln!(
            self.code,
            "\n#[derive(::core::fmt::Debug, ::core::clone::Clone{eq})]\npub enum {rust} {{"
        );
        for (tag, (label, variant, payload)) in cases.iter().enumerate() {
            payload.render_variant(&mut self.code, variant);
            let constructor = format!("{rust}::{variant}");
            let named_case = format!(
                "{VALUE}::Object(::std::collections::BTreeMap::from([({label:?}.into(), payload)]).into())"
            );
            let _ = writeln!(signature, "{label}={variant}:{:?}", payload.signature());
            match payload {
                Payload::Unit => {
                    let _ = writeln!(comparison, "    ({constructor}, {constructor}) => true,");
                    let _ = writeln!(
                        encode,
                        "    {constructor} => {OPTION}::Some(if WIRE {{ {VALUE}::from({label:?}) }} else {{ {VALUE}::U64({tag}) }}),"
                    );
                    let _ = writeln!(
                        decode,
                        "    ({tag}, {OPTION}::None) => {OPTION}::Some({constructor}),"
                    );
                }
                Payload::Tuple { ty, .. } => {
                    let _ = writeln!(
                        comparison,
                        "    ({constructor}(left), {constructor}(right)) => {}(left, right),",
                        ty.storage_eq()
                    );
                    compared_children.push(ty);
                    let _ = writeln!(
                        encode,
                        "    {constructor}(value) => {{\n        let payload = {}(value)?;\n        {OPTION}::Some(if WIRE {{ {named_case} }} else {{ {VALUE}::List([{VALUE}::U64({tag}), payload].into()) }})\n    }}",
                        ty.encoder("WIRE"),
                    );
                    let _ = writeln!(
                        decode,
                        "    ({tag}, {OPTION}::Some(value)) => {}(value).map({constructor}),",
                        ty.decoder("WIRE"),
                    );
                }
                Payload::NamedFields(fields) => {
                    let pattern_for = |side| {
                        fields
                            .iter()
                            .enumerate()
                            .map(|(index, field)| format!("{}: {side}_{index}", field.ident))
                            .collect::<Vec<_>>()
                            .join(", ")
                    };
                    let checks = fields
                        .iter()
                        .enumerate()
                        .map(|(index, field)| {
                            format!("{}(left_{index}, right_{index})", field.ty.storage_eq())
                        })
                        .collect::<Vec<_>>();
                    let _ = writeln!(
                        comparison,
                        "    ({constructor} {{ {} }}, {constructor} {{ {} }}) => {},",
                        pattern_for("left"),
                        pattern_for("right"),
                        conjunction(&checks)
                    );
                    compared_children.extend(fields.iter().map(|field| &field.ty));
                    let pattern = field_pattern(fields);
                    let _ = writeln!(
                        encode,
                        "    {constructor} {pattern} => {{\n        if WIRE {{",
                    );
                    payload::encode_fields(&mut encode, fields, "            ", "?");
                    let _ = write!(
                        encode,
                        "            let payload = {VALUE}::Object(::std::collections::BTreeMap::from([(\"fields\".into(), {VALUE}::Object(fields.into()))]).into());\n            {OPTION}::Some({named_case})\n        }} else {{\n            {OPTION}::Some({VALUE}::List([{VALUE}::U64({tag}), {VALUE}::List(["
                    );
                    for (index, field) in fields.iter().enumerate() {
                        let _ = write!(encode, "{}(field_{index})?, ", field.ty.encode());
                    }
                    encode.push_str("].into())].into()))\n        }\n    }\n");
                    let _ = writeln!(decode, "    ({tag}, {OPTION}::Some(value)) => {{");
                    decode.push_str("        let value = if named {\n            value.as_object().filter(|fields| fields.len() == 1)?.get(\"fields\")?\n        } else { value };\n");
                    decode_fields(&mut decode, fields, &constructor, "        ", "WIRE");
                    decode.push_str("    }\n");
                }
            }
        }
        self.code.push_str("}\n");
        encode.push('}');
        let _ = write!(decode, "    _ => {OPTION}::None,\n}}");
        self.signatures.insert(rust.clone(), signature);
        self.render_codec(codec, &encode, &decode);
        if compared_children.is_empty() {
            self.compare(codec, "left == right", []);
        } else {
            if cases.len() != 1 {
                comparison.push_str("    _ => false,\n");
            }
            comparison.push('}');
            self.compare(codec, &comparison, compared_children);
        }
        self.render_conversions(codec);
        Ok(())
    }

    fn render_conversions(&mut self, codec: &Codec) {
        let rust = &codec.rust;
        let decode = codec.decode();
        let encode = codec.encode();
        let _ = writeln!(
            self.code,
            "impl ::fret_data::IntoCanonical<{rust}> for {rust} {{ fn into_canonical(&self) -> {VALUE} {{ {encode}(self.clone()).unwrap_or({VALUE}::Null) }} }}"
        );
        let _ = writeln!(
            self.code,
            "\n#[allow(dead_code)]\nimpl {rust} {{\n    pub fn from_ui_value(value: &{VALUE}) -> {OPTION}<Self> {{ {decode}(value) }}\n    pub fn into_ui_value(self) -> {OPTION}<{VALUE}> {{ {encode}(self) }}\n}}"
        );
    }
}

fn conjunction(checks: &[String]) -> String {
    if checks.is_empty() {
        "left == right".to_owned()
    } else {
        checks.join(" && ")
    }
}

fn length_codec(allow_auto: bool) -> (String, String) {
    let envelope = "::fret_data::ActionWireEnvelope";
    let portable = format!("{envelope}::decode_length_payload(value, {allow_auto})");
    let decode = if allow_auto {
        let fit = "::fret_core::layout::Length::MaxContent";
        format!(
            "match value {{\n    {VALUE}::Length({fit}) if !WIRE => {OPTION}::Some({fit}),\n    _ => {portable},\n}}"
        )
    } else {
        format!("{portable}.filter(|length| ::fret_data::validate_abi_length(*length))")
    };
    let encode = format!(
        r#"let stored = {VALUE}::Length(value);
let value = &stored;
{decode}?;
if WIRE {{ {envelope}::encode_payload_with_codec("length-text", stored) }} else {{ {OPTION}::Some(stored) }}"#
    );
    (encode, decode)
}

// The VM accepts packed vector storage for two to four Number fields.
pub(super) fn vector_record(fields: &[(String, Option<u16>)]) -> bool {
    (2..=4).contains(&fields.len()) && fields.iter().all(|(_, id)| *id == Some(3))
}

fn primitive_name(id: u16) -> &'static str {
    [
        "Bool",
        "Int",
        "u64",
        "Number",
        "Ratio",
        "RatioScale",
        "Length",
        "Angle",
        "Duration",
        "Color",
        "Gradient",
        "String",
        "RichSpan",
        "RichText",
        "AssetRef<Icon>",
        "Null",
        "AssetRef<Image>",
        "AssetRef<Cue>",
        "AssetRef<Font>",
        "AssetRef<Cursor>",
        "Size",
        "TrackSize",
    ]
    .get(usize::from(id))
    .copied()
    .unwrap_or("UiValue")
}

pub(super) fn scalar_rust(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Bool => "::core::primitive::bool",
        ValueKind::I64 => "::core::primitive::i64",
        ValueKind::U64 => "::core::primitive::u64",
        ValueKind::F64 => "::core::primitive::f64",
        ValueKind::Str => "::std::sync::Arc<::core::primitive::str>",
        ValueKind::Color => "::fret_render::Color",
        ValueKind::Length => "::fret_core::layout::Length",
        _ => unreachable!("not a public v1 scalar"),
    }
}
