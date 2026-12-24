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
    ) -> Result<Member, Error> {
        let view = self
            .module
            .binding_type(id)
            .ok_or(Error::InvalidHostMetadata("write type"))?;
        let mut list = false;
        let mut child = id;
        let mut decode = String::new();
        if view.nonnull.is_none()
            && let Some(item) = view.element()
            && self.record(item)
        {
            list = true;
            child = item;
            decode.push_str("let [::fret_data::ValueStep::Index(index), rest @ ..] = steps else {return Err(invalid_write())}; let index=*index; let steps=rest; let token=token.descend(::fret_data::PathStep::Index(index))?;");
            if root {
                decode.push_str("let token=token.at_subtree();");
            }
        }
        let (ty, apply, token) = if self.record(child) {
            let record = self.codecs.codec(child, variant)?;
            let name = format!("{}Write", record.rust);
            // Only a back edge needs indirection. Ordinary nested writes stay inline.
            let recursive = self.active.contains(&child);
            if self.seen.insert(child) {
                self.active.insert(child);
                self.lens(child, &record, &name)?;
                self.active.remove(&child);
            }
            let _ = write!(decode, "let edit={name}::decode(token,value,steps)?;");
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
            (
                if recursive {
                    format!("::std::boxed::Box<{ty}>")
                } else {
                    ty
                },
                format!("{unbox}{target} ::fret_data::WriteLens::apply_and_extract(edit,field)?.0"),
                if recursive {
                    "::fret_data::WriteLens::into_token(*edit)"
                } else {
                    "::fret_data::WriteLens::into_token(edit)"
                },
            )
        } else {
            let secret = view.kind() == Some(Kind::SecretWrap) && view.child_type(0) == Some(11);
            let (proposal, canonical, read, convert) = if secret {
                (
                    "::fret_data::SecretStr<'s>".into(),
                    codec.rust.clone(),
                    "::fret_data::SecretStr::new(value.as_str().ok_or_else(invalid_write)?)".into(),
                    "::fret_data::Secret::new(proposed.expose_secret().to_owned())",
                )
            } else if id == 11 {
                (
                    "&'s str".into(),
                    "::std::string::String".into(),
                    "value.as_str().ok_or_else(invalid_write)?".into(),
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
            let _ = write!(
                decode,
                "if !steps.is_empty() {{return Err(invalid_write())}} let edit=::fret_data::Edit::new({read},token);"
            );
            (
                if proposal == canonical {
                    format!("::fret_data::Edit<'s, {proposal}>")
                } else {
                    format!("::fret_data::Edit<'s, {proposal}, {canonical}>")
                },
                format!("let (proposed,token)=edit.into_parts(); *field={convert}; token"),
                "edit.into_parts().1",
            )
        };
        Ok(Member {
            variant: variant.into(),
            ty,
            decode,
            apply,
            token: token.into(),
            list,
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
        let mut variants = String::new();
        let mut decode = String::new();
        let mut apply = String::new();
        let mut token = String::new();
        for (index, (key, child)) in fields.iter().enumerate() {
            let child = child.ok_or(Error::InvalidHostMetadata("field type"))?;
            let ident = default_identifier(key, self.edition);
            let mut variant = type_identifier(&ident);
            if variant == "Replace" {
                variant.push('_');
            }
            let field = self.codecs.codec(child, key)?;
            let member = self.member(child, &variant, &field, false)?;
            let _ = writeln!(variants, "{}", member.declaration(false));
            let construct = member.construct("Self", false);
            let _ = writeln!(
                decode,
                "            [::fret_data::ValueStep::Index({index}) | ::fret_data::ValueStep::Field({key:?}), steps @ ..] => {{ let token=token.descend(::fret_data::PathStep::Index({index}))?; {construct} }},"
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
                "            Self::{variant}{ignore} => {},",
                member.token
            );
        }
        let dec = codec.decode();
        let _ = writeln!(
            self.output,
            r#"
#[derive(Debug)]
pub enum {name}<'s> {{
    Replace(::fret_data::Edit<'s, {rust}>),
{variants}}}
impl<'s> {name}<'s> {{
    fn decode(token: ::fret_data::SettleToken<'s>, value: &'s ::fret_data::UiValue, steps: &[::fret_data::ValueStep<'_>]) -> Result<Self, ::fret_data::WriteRejection> {{
        Ok(match steps {{
            [] => Self::Replace(::fret_data::Edit::new({dec}(value).ok_or_else(invalid_write)?, token)),
{decode}            _ => return Err(invalid_write()),
        }})
    }}
}}
impl<'s> ::fret_data::WriteLens<'s> for {name}<'s> {{
    type Target={rust};
    fn into_token(self) -> ::fret_data::SettleToken<'s> {{
        match self {{
            Self::Replace(edit) => edit.into_parts().1,
{token}        }}
    }}
    fn apply_and_extract(self, staged: &mut Self::Target) -> Result<(::fret_data::SettleToken<'s>, ::fret_data::ExtractLeaf<Self::Target>), ::fret_data::WriteRejection> {{
        let token=match self {{
            Self::Replace(edit) => {{let (value,token)=edit.into_parts(); *staged=value; token}},
{apply}        }};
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
