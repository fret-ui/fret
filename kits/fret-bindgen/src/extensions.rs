mod layout;
mod lens;
use crate::{
    Error, Group, Name, Options, default_identifier,
    paths::{PathHandle, PathType},
    type_identifier,
    types::Codecs,
};
use fret_data::{patch::CompiledModule, runtime::FretBundle};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write,
};

fn enumeration(out: &mut String, name: &str, variants: &str) {
    let _ = writeln!(
        out,
        "#[allow(dead_code)]\n#[derive(Debug)]\npub enum {name}<'s> {{"
    );
    if variants.is_empty() {
        out.push_str("    #[doc(hidden)] __Empty(::core::convert::Infallible, ::core::marker::PhantomData<&'s ()>),\n");
    }
    out.push_str(variants);
    out.push_str("}\n");
}
fn route(out: &mut String, condition: &str, slot: &str, taint: &str, intent: &str) {
    let _ = writeln!(
        out,
        r#"            if {condition} {{
                let value = proposal()?;
                let ctx = WriteContext::new(*phase,*seat,*tx,ValueTaint::{taint}).with_edit_key(action);
                let token = SettleToken::new(&mut backend, {slot}, StackPath::default(), ctx);
                let intent = {intent};
                let _settled = handler(ctx,intent)?;
                return Ok(Dispatch::Handled);
            }}"#
    );
}
fn taint(bundle: &FretBundle, id: u16) -> &'static str {
    match bundle.taint(id) {
        Some(0) => "Public",
        Some(1) => "ContainsSecret",
        _ => "OuterSecret",
    }
}

pub(super) fn render<'a>(
    module: &'a CompiledModule,
    bundle: &FretBundle,
    codecs: &mut Codecs<'a>,
    paths: &[PathHandle],
    entries: &[Name],
    groups: &BTreeMap<String, Group>,
    options: &Options,
) -> Result<String, Error> {
    let mut out = String::new();
    let source = module.documents();
    layout::materials(&mut out, source, bundle, options.edition)?;
    layout::tokens(&mut out, source, bundle, options.edition)?;
    let slots = bundle.externs()?;
    let mut lenses = lens::Lenses {
        module,
        codecs,
        edition: options.edition,
        seen: BTreeSet::new(),
        active: BTreeSet::new(),
        output: String::new(),
    };
    let mut top = String::new();
    let mut routes = String::new();
    let mut grouped = BTreeMap::<String, String>::new();
    for path in paths {
        let key = &path.name.source;
        let id = path.id;
        let override_type = options.path_types.contains_key(key);
        if let Some(ty) = options
            .path_types
            .get(key)
            .filter(|ty| id & 0x7fff >= 32 && crate::rust_type::known_codec(ty).is_none())
        {
            let ty = crate::rust_type::normalize(ty, options.edition)
                .ok_or(Error::InvalidHostMetadata("override"))?;
            let hash = slots
                .iter()
                .find(|slot| slot.name == key)
                .ok_or(Error::InvalidHostMetadata("extern"))?
                .descriptor
                .type_layout_hash;
            let hash = if id & 0x8000 != 0 {
                layout::hash(source, id & 0x7fff)
                    .ok_or(Error::InvalidHostMetadata("nullable override"))?
            } else {
                hash
            };
            let _ = writeln!(
                out,
                "const _: () = assert!(<{ty} as ::fret_data::UiCodecLayout>::TYPE_LAYOUT_HASH == {hash}, \"Fret type layout mismatch\");"
            );
        }
        if !path.writable {
            continue;
        }
        let codec = match &path.ty {
            PathType::Schema(codec) => codec.clone(),
            PathType::Stored(ty) if override_type => lenses.codecs.override_codec(ty),
            _ => lenses.codecs.codec(id, &path.name.ident)?,
        };
        let group = groups
            .iter()
            .find_map(|(name, g)| Some((name, g, g.paths.get(key)?)));
        let variant = type_identifier(group.map_or(&path.name.ident, |(_, _, local)| local));
        let member = lenses.member(id, &variant, &codec, true)?;
        let intent = if let Some((name, g, _)) = group {
            let _ = writeln!(
                grouped.entry(name.clone()).or_default(),
                "{}",
                member.declaration(false)
            );
            format!(
                "WriteIntent::{}({})",
                g.variant,
                member.construct(&format!("{name}::Write"), false)
            )
        } else {
            let _ = writeln!(top, "{}", member.declaration(false));
            member.construct("WriteIntent", false)
        };
        route(
            &mut routes,
            &format!("root == self.paths.{}.id()", path.name.ident),
            "TargetSlot::Extern(root)",
            taint(bundle, id),
            &intent,
        );
    }
    for (module, group) in groups {
        let body = grouped.remove(module).unwrap_or_default();
        enumeration(&mut out, &format!("{}BusWrite", group.variant), &body);
        if !body.is_empty() {
            let _ = writeln!(top, "    {}({module}::Write<'s>),", group.variant);
        }
    }
    let mut handles = String::new();
    for entry in entries {
        let ports = bundle.entry_ports(&entry.source)?;
        if ports.is_empty() {
            continue;
        }
        let prefix = type_identifier(&entry.source);
        let mut fields = String::new();
        let mut init = String::new();
        for port in ports {
            let desc = port.descriptor;
            let name = port
                .name
                .map_or_else(|| format!("port_{}", desc.port_id), str::to_owned);
            let key = default_identifier(&name, options.edition);
            let variant = format!("{prefix}{}", type_identifier(&key));
            let id = port
                .type_id
                .or_else(|| layout::lookup(source, desc.type_layout_hash));
            let ty = if let Some(id) = id {
                lenses.codecs.codec(id, &variant)?.rust
            } else if !port.event_fields.is_empty() {
                let mut fields = String::new();
                for (_, id) in port.event_fields {
                    let _ = write!(fields, "{},", lenses.codecs.codec(id, &variant)?.rust);
                }
                format!("({fields})")
            } else if desc.type_layout_hash == 0 {
                "()".into()
            } else {
                "::fret_data::UiValue".into()
            };
            let port_id = desc.port_id;
            let _ = writeln!(fields, "    pub {key}: RootPort<{ty}>,");
            let _ = writeln!(
                init,
                "            {key}: RootPort {{ mount: mount.clone(), id: {port_id}, marker: ::core::marker::PhantomData }},"
            );
            if desc.flags & 2 != 0 {
                let id = id.ok_or(Error::InvalidHostMetadata("inout type"))?;
                let codec = lenses.codecs.codec(id, &variant)?;
                let member = lenses.member(id, &variant, &codec, true)?;
                let _ = writeln!(top, "{}", member.declaration(true));
                route(
                    &mut routes,
                    &format!("let Some((mount,{port_id})) = port"),
                    &format!("TargetSlot::EntryPort {{mount:mount.clone(),port_id:{port_id}}}"),
                    taint(bundle, id),
                    &member.construct("WriteIntent", true),
                );
            }
        }
        let method = &entry.ident;
        let _ = writeln!(
            handles,
            "#[allow(dead_code)]\n#[derive(Debug, Clone)]\npub struct {prefix}Ports {{\n{fields}}}
#[allow(dead_code)]
impl Bindings {{
    pub fn {method}_ports(&self) -> ::core::option::Option<{prefix}Ports> {{
        let mount=&self.mounted.as_ref()?.id;
        ::core::option::Option::Some({prefix}Ports {{
{init}        }})
    }}
}}"
        );
    }
    if !handles.is_empty() {
        out.push_str(PORT);
        out.push_str(&handles);
    }
    out.push_str(&lenses.output);
    enumeration(&mut out, "WriteIntent", &top);
    if paths.is_empty()
        && bundle
            .host_bus()
            .is_some_and(|bus| bus.header.entry_port_count == 0)
    {
        out.push_str(EMPTY);
    } else {
        out.push_str(&include_str!("extensions/dispatch.in").replace("$ROUTES", &routes));
    }
    if paths.iter().any(|path| path.secret) {
        out.push_str(RECEIPT);
    }
    submit(&mut out, module, lenses.codecs, options)?;
    Ok(out)
}
const PORT: &str = r#"
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct RootPort<T> {
    pub mount: ::fret_data::MountId,
    pub id: u16,
    marker: ::core::marker::PhantomData<fn() -> T>,
}
"#;

fn submit(
    out: &mut String,
    module: &CompiledModule,
    codecs: &mut Codecs<'_>,
    options: &Options,
) -> Result<(), Error> {
    for action in module
        .bundle_actions()
        .into_iter()
        .filter(|a| !crate::host_bus::action_is_public(a.descriptor.flags))
    {
        let Some(name) = action.name else { continue };
        let Some(id) = layout::lookup(module.documents(), action.descriptor.payload_layout_hash)
        else {
            continue;
        };
        if !codecs.supports_secret(id, &mut BTreeSet::new()) {
            continue;
        }
        let ident = default_identifier(name, options.edition);
        let codec = codecs.codec(id, &ident)?;
        let rust = &codec.rust;
        let decode = codec.decode();
        let _ = writeln!(
            out,
            r#"
#[allow(dead_code)]
impl Bindings {{
    pub fn submit_{ident}(grant: &mut ::fret_data::patch::SubmitGrant, mount: &::fret_data::patch::MountedBlueprint,
        tree: &::fret_data::UiTree, store: &mut ::fret_data::DataStore, action: &::fret_data::UiAction, recipient: &str,
    ) -> Result<{rust}, ::fret_data::patch::SubmitReceiptError> {{
        use ::fret_data::patch::SubmitReceiptError::Mismatch;
        let ::fret_data::UiAction::Trigger {{action, tx, ..}}=action else {{return Err(Mismatch)}};
        if Self::verify_mount(mount).is_err() || store.action_interner().resolve(*action) != ::core::option::Option::Some({name:?}) {{return Err(Mismatch)}}
        let mut receipt = grant.issue(mount,tree,store,*tx)?;
        let value=grant.consume(&mut receipt,mount,tree,store,recipient,*tx)?;
        {decode}(value).ok_or(Mismatch)
    }}
}}"#
        );
    }
    Ok(())
}

const EMPTY: &str = r#"
#[allow(dead_code)]
impl Bindings {
    pub fn verify_mount(mount: &dyn ::fret_data::HostBindableMount) -> Result<(), SchemaMismatch> {
        let hash=mount.host_schema_hash();
        if hash==::core::option::Option::Some(HOST_SCHEMA_HASH){Ok(())}else{Err(SchemaMismatch{expected:HOST_SCHEMA_HASH,actual:hash.unwrap_or_default()})}
    }
    pub fn bind_mount(mount: &dyn ::fret_data::HostBindableMount, _tree:&::fret_data::UiTree, store:&mut ::fret_data::DataStore) -> Result<Self,SchemaMismatch> {
        Self::verify_mount(mount)?;
        Ok(Self::intern(store))
    }
    pub fn settle_write<B: ::fret_data::SettleBackend>(&self, backend: &mut B, action: &::fret_data::UiAction,
        _handler: impl for<'s> FnOnce(::fret_data::WriteContext<'s>, WriteIntent<'s>) -> Result<::fret_data::Settled<'s>, ::fret_data::WriteRejection>,
    ) -> ::fret_data::SettleDispatch {
        let backend: &mut dyn ::fret_data::SettleBackend = backend;
        self.dispatch_write(backend, action)
    }

    #[inline(never)]
    fn dispatch_write(&self, _backend: &mut dyn ::fret_data::SettleBackend, action: &::fret_data::UiAction) -> ::fret_data::SettleDispatch {
        match action { ::fret_data::UiAction::SetPath {..} => ::fret_data::SettleDispatch::UnmatchedMount, _ => ::fret_data::SettleDispatch::NotWrite }
    }
}
"#;

const RECEIPT: &str = r#"
#[allow(dead_code)]
impl Bindings {
    /// Issue a one-use receipt for a payload-free submit trigger under a trusted grant.
    pub fn submit_receipt(&self, grant: &mut ::fret_data::patch::SubmitGrant, mount: &::fret_data::patch::MountedBlueprint,
        tree: &::fret_data::UiTree, store: &mut ::fret_data::DataStore, event: &::fret_data::UiAction,
    ) -> Result<::fret_data::patch::SubmitReceipt, ::fret_data::patch::SubmitReceiptError> {
        use ::fret_data::patch::SubmitReceiptError::Mismatch;
        let ::fret_data::UiAction::Trigger {action, tx, payload: ::core::option::Option::None, ..}=event else {return Err(Mismatch)};
        let name=self.actions.name(*action).ok_or(Mismatch)?;
        if Self::verify_mount(mount).is_err() || store.action_interner().resolve(*action) != ::core::option::Option::Some(name) {return Err(Mismatch)}
        grant.issue(mount,tree,store,*tx)
    }
}
"#;
