use crate::{
    Error, RustEdition, default_identifier, type_identifier,
    types::{Codec, Codecs},
};
use fret_data::{blueprint::type_table::NominalTypeKind as Kind, patch::CompiledModule};
use std::{collections::BTreeSet, fmt::Write};

pub(super) struct Lenses<'a, 'b> {
    pub module: &'a CompiledModule,
    pub codecs: &'b mut Codecs<'a>,
    pub edition: RustEdition,
    pub seen: BTreeSet<u16>,
    pub active: BTreeSet<u16>,
    pub output: String,
}

pub(super) struct Member {
    variant: String,
    ty: String,
    decode: String,
    apply: String,
    token: String,
    list: bool,
    recursive: bool,
}
impl Member {
    pub fn declaration(&self, mount: bool) -> String {
        let Self {
            variant, ty, list, ..
        } = self;
        if *list || mount {
            let id = if mount {
                "mount: ::fret_data::MountId, "
            } else {
                ""
            };
            let index = if *list { "index: usize, " } else { "" };
            format!("    {variant} {{ {id}{index}edit: {ty} }},")
        } else {
            format!("    {variant}({ty}),")
        }
    }
    pub fn construct(&self, parent: &str, mount: bool) -> String {
        let Self {
            variant,
            list,
            decode,
            ..
        } = self;
        let ctor = format!("{parent}::{variant}");
        if *list || mount {
            let id = if mount { "mount: mount.clone(), " } else { "" };
            let idx = if *list { "index, " } else { "" };
            format!("{{ {decode} {ctor} {{ {id}{idx}edit }} }}")
        } else {
            format!("{{ {decode} {ctor}(edit) }}")
        }
    }
}
impl Lenses<'_, '_> {
    pub fn member(
        &mut self,
        id: u16,
        variant: &str,
        codec: &Codec,
        root: bool,
        external: bool,
    ) -> Result<Member, Error> {
        let view = self
            .module
            .binding_type(id)
            .ok_or(Error::InvalidHostMetadata("write type"))?;
        let mut list = false;
        let mut recursive = false;
        let mut child = id;
        let mut decode = String::new();
        if !external
            && view.nonnull.is_none()
            && let Some(item) = view.element()
            && self.record(item)
        {
            list = true;
            child = item;
            decode.push_str("let [::fret_data::ValueStep::Index(index), rest @ ..] = steps else {return Err(invalid_write())}; let index=*index; let steps=rest; let path=path.descend(::fret_data::PathStep::Index(index))?;");
        }
        let (ty, apply, token) = if !external && self.record(child) {
            if root {
                decode.insert_str(0, "let path=::fret_data::StackPath::default();");
            }
            let record = self.codecs.codec(child, variant)?;
            let name = format!("{}Write", record.rust);
            // Only a back edge needs indirection. Ordinary nested writes stay inline.
            recursive = self.active.contains(&child);
            if self.seen.insert(child) {
                self.codecs.reserve_name(&name, &record.rust)?;
                self.active.insert(child);
                self.lens(child, &record, &name)?;
                self.active.remove(&child);
            }
            let _ = write!(decode, "let edit={name}::decode(token,path,steps)?;");
            if recursive {
                decode.push_str("let edit=::std::boxed::Box::new(edit);");
            }
            let target = if list {
                "let ::core::option::Option::Some(field)=field.get_mut(index) else { let reason=invalid_write(); let _settled=::fret_data::WriteLens::into_token(edit).reject(reason.clone()); return Err(reason); };"
            } else {
                ""
            };
            let ty = format!("{name}<'s>");
            let unbox = if recursive { "let edit=*edit;" } else { "" };
            let width = if list { 2 } else { 1 };
            (
                if recursive {
                    format!("::std::boxed::Box<{ty}>")
                } else {
                    ty
                },
                format!("{unbox}{target} edit.apply_at(field, depth+{width})?"),
                format!("{unbox} edit.token_at(depth+{width})"),
            )
        } else if !root && id & 0x7fff >= 32 && view.kind() != Some(Kind::SecretWrap) {
            let _ = write!(
                decode,
                "if !steps.is_empty() {{return Err(invalid_write())}} let edit=PendingEdit::new(token.absolute_proposal()?,token,path,{});",
                codec.decode()
            );
            (
                format!("PendingEdit<'s, {}>", codec.rust),
                "edit.apply_at(field,depth+1)?".into(),
                "edit.field.at(depth+1).into_parts().1".into(),
            )
        } else {
            let secret = view.kind() == Some(Kind::SecretWrap) && view.child_type(0) == Some(11);
            let (proposal, canonical, mut read, convert) = if secret {
                (
                    "::fret_data::SecretStr<'s>".into(),
                    codec.rust.clone(),
                    "::fret_data::SecretStr::new(text)".into(),
                    "::fret_data::Secret::new(proposed.expose_secret().to_owned())",
                )
            } else if id == 11 {
                (
                    "&'s str".into(),
                    "::std::string::String".into(),
                    "text".into(),
                    "proposed.into()",
                )
            } else {
                (
                    codec.rust.clone(),
                    codec.rust.clone(),
                    format!("{}(value).ok_or_else(invalid_write)?", codec.decode()),
                    "proposed",
                )
            };
            if external {
                decode.push_str(r#"if !steps.is_empty() {return Err(::fret_data::WriteRejection { code: "unsupported_subpath".into(), message: "External codecs require a whole-value write".into() })}; "#);
            } else {
                decode.push_str("if !steps.is_empty() {return Err(invalid_write())}; ");
            }
            // Top-level owned edits expose the configured domain type directly.
            if root && (external || (id & 0x7fff >= 32 && view.kind() != Some(Kind::SecretWrap))) {
                decode.push_str("if !ctx.is_commit() {let _settled=token.defer_raw(); return Ok(Dispatch::Handled)}; ");
            }
            if secret || id == 11 {
                decode.push_str(r#"let text=if token.context().is_cancel() { "" } else { token.absolute_proposal()?.as_str().ok_or_else(invalid_write)? }; "#);
            } else if external || id & 0x7fff >= 32 {
                decode.push_str("let value=token.absolute_proposal()?; ");
            } else {
                let address = if root {
                    "::fret_data::StackPath::default()"
                } else {
                    "path"
                };
                read = format!("token.decode_proposal_at(&{address}, {})?", codec.decode());
                if matches!(id & 0x7fff, 0..=5 | 7 | 8) {
                    // Cancel carries no proposal and can outlive the addressed row.
                    read = format!(
                        "if token.context().is_cancel() {{ ::core::default::Default::default() }} else {{ {read} }}"
                    );
                }
            }
            let edit = if root {
                "::fret_data::Edit"
            } else {
                "FieldEdit"
            };
            let path = if root { "" } else { ",path" };
            let _ = write!(decode, "let edit={edit}::new({read},token{path});");
            (
                if proposal == canonical {
                    format!("{edit}<'s, {proposal}>")
                } else {
                    format!("{edit}<'s, {proposal}, {canonical}>")
                },
                format!(
                    "let (proposed,token)=edit.at(depth+1).into_parts(); *field={convert}; token"
                ),
                "edit.at(depth+1).into_parts().1".into(),
            )
        };
        Ok(Member {
            variant: variant.into(),
            ty,
            decode,
            apply,
            token,
            list,
            recursive,
        })
    }
    fn record(&self, id: u16) -> bool {
        self.module
            .binding_type(id)
            .is_some_and(|v| v.nonnull.is_none() && v.fields().is_some())
    }
    fn lens(&mut self, id: u16, codec: &Codec, name: &str) -> Result<(), Error> {
        let rust = &codec.rust;
        let view = self
            .module
            .binding_type(id)
            .ok_or(Error::InvalidHostMetadata("write record"))?;
        let (fields, _) = view
            .fields()
            .ok_or(Error::InvalidHostMetadata("write fields"))?;
        let mut has_back_edge = false;
        let mut variants = String::new();
        let mut decode = String::new();
        let mut apply = String::new();
        let mut token = String::new();
        for (index, (key, child)) in fields.iter().enumerate() {
            let child = child.ok_or(Error::InvalidHostMetadata("field type"))?;
            let ident = default_identifier(key, self.edition);
            let mut variant = type_identifier(&ident);
            if matches!(variant.as_str(), "Replace" | "Deferred") {
                variant.push('_');
            }
            let field = self.codecs.codec(child, key)?;
            let member = self.member(child, &variant, &field, false, false)?;
            let _ = writeln!(variants, "{}", member.declaration(false));
            let construct = member.construct("Self", false);
            let defer = if member.recursive {
                has_back_edge = true;
                "if !token.context().is_commit() {return Ok(Self::Deferred(FieldEdit::new((),token,path)))} "
            } else {
                ""
            };
            let _ = writeln!(
                decode,
                "            [::fret_data::ValueStep::Index({index}) | ::fret_data::ValueStep::Field({key:?}), steps @ ..] => {{ {defer}let path=path.descend(::fret_data::PathStep::Index({index}))?; {construct} }},"
            );
            let (pat, ignore) = if member.list {
                ("{index,edit}", "{edit,..}")
            } else {
                ("(edit)", "(edit)")
            };
            let _ = writeln!(
                apply,
                "            Self::{variant}{pat} => {{let field=&mut staged.{ident}; {} }},",
                member.apply
            );
            let _ = writeln!(
                token,
                "            Self::{variant}{ignore} => {{{}}},",
                member.token
            );
        }
        if has_back_edge {
            variants.push_str("    #[doc(hidden)] Deferred(FieldEdit<'s, ()>),\n");
            token.push_str("            Self::Deferred(edit) => edit.at(depth).into_parts().1,\n");
            apply.push_str("            Self::Deferred(edit) => { let reason=invalid_write(); let _settled=edit.reject(reason.clone()); return Err(reason); },\n");
        }
        let channel = if crate::types::vector_record(fields) {
            "        let component;\n        let steps = if let ([], ::core::option::Option::Some(axis)) = (steps, token.context().channel()) {\n            component = [::fret_data::ValueStep::Index(axis.index())];\n            &component[..]\n        } else { steps };\n"
        } else {
            ""
        };
        let dec = codec.decode();
        let _ = writeln!(
            self.output,
            r#"
#[derive(Debug)]
pub enum {name}<'s> {{
    Replace(PendingEdit<'s, {rust}>),
{variants}}}
impl<'s> {name}<'s> {{
    fn decode(token: ::fret_data::SettleToken<'s>, path: ::fret_data::StackPath, steps: &[::fret_data::ValueStep<'_>]) -> Result<Self, ::fret_data::WriteRejection> {{
{channel}        Ok(match steps {{
            [] => Self::Replace(PendingEdit::new(token.absolute_proposal()?, token, path, {dec})),
{decode}            _ => return Err(invalid_write()),
        }})
    }}
    fn token_at(self, depth: usize) -> ::fret_data::SettleToken<'s> {{
        match self {{
            Self::Replace(edit) => edit.field.at(depth).into_parts().1,
{token}        }}
    }}
    fn apply_at(self, staged: &mut {rust}, depth: usize) -> Result<::fret_data::SettleToken<'s>, ::fret_data::WriteRejection> {{
        Ok(match self {{
            Self::Replace(edit) => edit.apply_at(staged, depth)?,
{apply}        }})
    }}
}}
impl<'s> ::fret_data::WriteLens<'s> for {name}<'s> {{
    type Target={rust};
    fn into_token(self) -> ::fret_data::SettleToken<'s> {{ self.token_at(0) }}
    fn apply_and_extract(self, staged: &mut Self::Target) -> Result<(::fret_data::SettleToken<'s>, ::fret_data::ExtractLeaf<Self::Target>), ::fret_data::WriteRejection> {{
        let token=self.apply_at(staged,0)?;
        Ok((token, |staged, steps| {{
            let root=staged.clone().into_ui_value()?;
            let mut value=&root;
            for step in steps {{ value=match step {{
                ::fret_data::PathStep::Index(i)=>value.as_list()?.get(*i)?,
                ::fret_data::PathStep::Field(key)=>value.as_object()?.get(*key)?,
                _ => return ::core::option::Option::None,
            }}; }}
            ::core::option::Option::Some(value.clone())
        }}))
    }}
}}"#
        );
        Ok(())
    }
}
