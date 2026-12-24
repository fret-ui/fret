use std::{borrow::Cow, collections::BTreeMap};

use fret_data::{ValueKind, patch::CompiledModule};

use crate::{
    Error, Name, Options, declarations_by_name,
    host_bus::HostBus,
    names,
    push_constants::Block,
    rust_type,
    types::{Codec, Codecs, scalar_rust},
};

pub(super) enum PathType {
    Stored(String),
    Schema(Codec),
}

impl PathType {
    pub fn abi_signature(&self) -> Cow<'_, str> {
        match self {
            Self::Stored(ty) => Cow::Borrowed(ty),
            Self::Schema(codec) => Cow::Owned(codec.abi_signature()),
        }
    }

    pub fn rust(&self) -> &str {
        match self {
            Self::Stored(ty) => ty,
            Self::Schema(codec) => &codec.rust,
        }
    }
}

pub(super) struct PathHandle {
    pub id: u16,
    pub secret: bool,
    pub name: Name,
    pub ty: PathType,
    pub writable: bool,
    pub push_constants: Option<Block>,
}

pub(super) fn collect(
    compiled: &CompiledModule,
    bus: &HostBus,
    codecs: &mut Codecs<'_>,
    options: &Options,
) -> Result<Vec<PathHandle>, Error> {
    let blueprint = compiled.documents();
    let declarations = declarations_by_name(blueprint, "extern");
    let resolved = compiled.public_bundle_externs()?;
    if resolved.len() != bus.externs.len() {
        return Err(Error::InvalidHostMetadata("extern"));
    }
    let externs: BTreeMap<_, _> = resolved
        .into_iter()
        .zip(&bus.externs)
        .map(|((source, readonly, ty), layout)| {
            if readonly != layout.readonly {
                return Err(Error::InvalidHostMetadata("extern"));
            }
            Ok((source, (layout, ty)))
        })
        .collect::<Result<_, _>>()?;
    let keys = externs.keys().copied().collect();
    crate::validate_overrides(&options.path_types, &keys, "path")?;
    names(keys, Some(&options.path_names), "path", options.edition)?
        .into_iter()
        .map(|mut name| {
            let (layout, id) = externs[name.source.as_str()];
            if let Some(declaration) = declarations.get(name.source.as_str()) {
                name.annotate(blueprint, declaration);
            }
            let view = compiled
                .bundle_host_type(id)
                .ok_or(Error::InvalidHostMetadata("extern type"))?;
            let base = view.nonnull.unwrap_or(id);
            let scalar = codecs.scalar_kind(base);
            let length = scalar == Some(ValueKind::Length);
            let checked = length || matches!(base, 4 | 5);
            let ty = if let Some(ty) = options.path_types.get(&name.source) {
                let rust = rust_type::normalize(ty, options.edition).ok_or_else(|| {
                    Error::InvalidType {
                        path: name.source.clone(),
                        ty: ty.clone(),
                    }
                })?;
                let incompatible = rust_type::known_codec(&rust).is_some_and(|codec| {
                    let Ok((kind, optional)) = codec else {
                        return true;
                    };
                    let compatible = match kind {
                        ValueKind::Null => base == 15 || view.nonnull.is_some() && !checked,
                        ValueKind::U64 if scalar.is_none() => view
                            .cases()
                            .is_some_and(|(_, cases)| cases.iter().any(|(_, ty)| ty.is_none())),
                        _ => Some(kind) == scalar,
                    };
                    !compatible || optional && (checked || view.nonnull.is_none())
                });
                if incompatible {
                    let authored = view.name().and_then(|name| name.rsplit("::").next());
                    let abi = match authored {
                        Some(authored) if view.nonnull.is_some() => format!("{authored}?"),
                        Some(authored) => authored.to_owned(),
                        None => codecs.codec(id, &name.ident)?.signature,
                    };
                    return Err(Error::IncompatiblePathType {
                        path: name.source,
                        ty: ty.clone(),
                        abi,
                    });
                }
                if base >= 32 && rust_type::known_codec(&rust).is_none() {
                    let inner = codecs.override_codec(&rust);
                    PathType::Schema(if view.nonnull.is_some() {
                        codecs.nullable(&inner)
                    } else {
                        inner
                    })
                } else if checked {
                    PathType::Schema(codecs.checked_path(base, view.nonnull.is_some(), rust)?)
                } else {
                    PathType::Stored(rust)
                }
            } else if length {
                PathType::Schema(codecs.checked_path(
                    base,
                    view.nonnull.is_some(),
                    scalar_rust(ValueKind::Length).to_owned(),
                )?)
            } else if !checked
                && view.nonnull.is_none()
                && let Some(kind) = scalar
            {
                PathType::Stored(scalar_rust(kind).to_owned())
            } else {
                PathType::Schema(codecs.codec(id, &name.ident)?)
            };
            Ok(PathHandle {
                name,
                id,
                secret: false,
                ty,
                writable: !layout.readonly,
                push_constants: Block::for_extern(compiled, id, layout, codecs, options.edition)?,
            })
        })
        .collect()
}
