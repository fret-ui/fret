use std::fmt::Write;

use crate::paths::{PathHandle, PathType};

pub(super) fn render(
    out: &mut String,
    paths: &[&PathHandle],
    group: Option<&crate::Group>,
    groups: &[&str],
) {
    let local = |path: &PathHandle| {
        group
            .and_then(|g| g.paths.get(&path.name.source))
            .cloned()
            .unwrap_or_else(|| path.name.ident.clone())
    };
    let fields = paths
        .iter()
        .map(|path| (path, &path.ty))
        .collect::<Vec<_>>();
    if fields.is_empty() && groups.is_empty() {
        return;
    }

    out.push_str("\n#[allow(deprecated)]\n#[derive(::core::fmt::Debug, ::core::default::Default)]\nstruct ViewModelState {\n");
    for (path, ty) in &fields {
        let _ = writeln!(
            out,
            "    {}: ::core::option::Option<{}>,",
            local(path),
            ty.rust(),
        );
    }
    let count = fields.len();
    let words = count.div_ceil(64);
    let _ = writeln!(
        out,
        r#"}}

/// Host-owned values for public typed externs. Setters queue values for the next sync.
#[allow(dead_code)]
#[derive(::core::fmt::Debug)]
pub struct ViewModel {{
    store: ::fret_data::store::StoreId,
    state: ViewModelState,
    revisions: [::core::option::Option<::core::primitive::u64>; {count}],
    dirty_words: [::core::primitive::u64; {words}],"#,
    );
    for (index, (_, ty)) in fields.iter().enumerate() {
        let key = match ty {
            PathType::Stored(ty) => format!("::fret_data::PathKey<{ty}>"),
            PathType::Schema(_) => "::fret_data::PathId".to_owned(),
        };
        let _ = writeln!(out, "    key_{index}: {key},");
    }
    for bus in groups {
        let _ = writeln!(out, "    pub {bus}: {bus}::ViewModel,");
    }
    out.push_str("}\n");
    if group.is_none() {
        out.push_str(SYNC_ERROR);
    }
    let _ = writeln!(
        out,
        r#"
#[allow(dead_code)]
impl ViewModel {{
    /// Binds this model to the store that owns the extern paths.
    pub fn bind(bundle: &::fret_data::runtime::FretBundle, store: &mut ::fret_data::DataStore) -> ::core::result::Result<Self, SchemaMismatch> {{
        Bindings::verify_schema(bundle)?;"#
    );
    for (path, _) in fields.iter().filter(|(path, _)| path.secret) {
        let _ = writeln!(
            out,
            "        let secret = store.path({:?}); let _ = store.set_privacy(secret, ::fret_data::PathPrivacy::Secret);",
            path.name.source
        );
    }
    let _ = writeln!(
        out,
        r#"        ::core::result::Result::Ok(Self {{
            store: store.id(),
            state: ::core::default::Default::default(),
            revisions: [::core::option::Option::None; {count}],
            dirty_words: [0; {words}],"#,
    );
    for (index, (path, ty)) in fields.iter().enumerate() {
        let intern = match ty {
            PathType::Stored(_) => "key",
            PathType::Schema(_) => "path",
        };
        let _ = writeln!(
            out,
            "            key_{index}: store.{intern}({:?}),",
            path.name.source
        );
    }
    for bus in groups {
        let _ = writeln!(
            out,
            "            {bus}: {bus}::ViewModel::bind(bundle,store)?,"
        );
    }
    out.push_str("        })\n    }\n");
    out.push_str(r#"
    /// Refreshes the comparison values after writes by the UI or another host caller.
    /// Pending host writes stay queued.
    pub fn sync_from_store(&mut self, store: &::fret_data::DataStore) -> ::core::result::Result<(), ViewModelSyncError> {
        if store.id() != self.store {
            return ::core::result::Result::Err(ViewModelSyncError::WrongStore);
        }
"#);
    for (index, (path, ty)) in fields.iter().enumerate() {
        let name = local(path);
        let (key, decode) = match ty {
            PathType::Stored(ty) => (
                format!("self.key_{index}.id()"),
                format!("<{ty} as ::fret_data::UiValueCodec>::decode"),
            ),
            PathType::Schema(codec) => (format!("self.key_{index}"), codec.decode()),
        };
        let word = index / 64;
        let bit = 1_u64 << (index % 64);
        let _ = writeln!(
            out,
            r#"        if self.dirty_words[{word}] & {bit:#x} == 0 && self.revisions[{index}] != store.revision({key}) {{
            self.state.{name} = store.{}({key}).and_then({decode});
            self.revisions[{index}] = store.revision({key});
        }}"#,
            if path.secret { "get" } else { "public_value" }
        );
    }
    for bus in groups {
        let _ = writeln!(out, "        self.{bus}.sync_from_store(store)?;");
    }
    out.push_str(
        r#"        ::core::result::Result::Ok(())
    }

    /// Forgets the comparison values while keeping pending host writes queued.
    pub fn invalidate(&mut self) {
        self.revisions.fill(::core::option::Option::None);
"#,
    );
    for (index, (path, _)) in fields.iter().enumerate() {
        let name = local(path);
        let word = index / 64;
        let bit = 1_u64 << (index % 64);
        let _ = writeln!(
            out,
            "        if self.dirty_words[{word}] & {bit:#x} == 0 {{ self.state.{name} = ::core::option::Option::None; }}"
        );
    }
    for bus in groups {
        let _ = writeln!(out, "        self.{bus}.invalidate();");
    }
    out.push_str("    }\n");

    for (index, (path, ty)) in fields.iter().enumerate() {
        let name = local(path);
        let compare = match ty {
            PathType::Stored(ty) => format!("<{ty} as ::fret_data::UiValueCodec>::storage_eq"),
            PathType::Schema(codec) => codec.storage_eq(),
        };
        let ty = ty.rust();
        let word = index / 64;
        let bit = 1_u64 << (index % 64);
        path.name.attributes.render(out, "    ");
        let _ = writeln!(
            out,
            r#"    pub fn set_{name}(&mut self, value: {ty}) {{
        if (self.revisions[{index}].is_none() && self.dirty_words[{word}] & {bit:#x} == 0)
            || !self.state.{name}.as_ref().is_some_and(|saved| {compare}(saved, &value)) {{
            self.state.{name} = ::core::option::Option::Some(value);
            self.dirty_words[{word}] |= {bit:#x};
        }}
    }}
"#,
        );
    }
    if fields.is_empty() {
        out.push_str("    pub fn sync_to_store(&mut self, store: &mut ::fret_data::DataStore) -> ::core::result::Result<usize, ViewModelSyncError> {\n        let mut changed_count = 0;\n");
    } else {
        out.push_str(SYNC_START);
        for (index, (path, ty)) in fields.iter().enumerate() {
            let name = local(path);
            let base = &path.name.source;
            let privacy = if path.secret { "Secret" } else { "Public" };
            let (key, encode) = match ty {
                PathType::Stored(ty) => (
                    format!("self.key_{index}.id()"),
                    format!("<{ty} as ::fret_data::UiValueCodec>::encode"),
                ),
                PathType::Schema(codec) => (format!("self.key_{index}"), codec.encode()),
            };
            let _ = writeln!(
                out,
                r#"                    {index} => {{
                        let key = {key};
                        let value = self.state.{name}.as_ref().cloned().expect("dirty view model field");
                        let encoded = {encode}(value).ok_or(ViewModelSyncError::Rejected(key))?;
                        let changed = publish(store, key, {base:?}, ::fret_data::PathPrivacy::{privacy}, encoded)?;
                        self.revisions[{index}] = store.revision(key);
                        changed
                    }}"#,
            );
        }
        out.push_str(SYNC_END);
    }
    for bus in groups {
        let _ = writeln!(
            out,
            "        changed_count += self.{bus}.sync_to_store(store)?;"
        );
    }
    out.push_str("        ::core::result::Result::Ok(changed_count)\n    }\n}\n");
}

const SYNC_ERROR: &str = r#"
#[derive(::core::fmt::Debug, ::core::clone::Clone, ::core::marker::Copy, ::core::cmp::PartialEq, ::core::cmp::Eq)]
pub enum ViewModelSyncError {
    WrongStore,
    Rejected(::fret_data::PathId),
}

impl ::core::fmt::Display for ViewModelSyncError {
    fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
        match self {
            Self::WrongStore => f.write_str("view model belongs to a different DataStore"),
            Self::Rejected(path) => ::core::write!(f, "DataStore rejected view model path {path:?}"),
        }
    }
}

impl ::core::error::Error for ViewModelSyncError {}
"#;

const SYNC_START: &str = r#"    /// Publishes changed fields and returns the number of changed store values.
    /// If a write fails, the rejected and pending fields stay dirty for a retry.
    pub fn sync_to_store(&mut self, store: &mut ::fret_data::DataStore) -> ::core::result::Result<::core::primitive::usize, ViewModelSyncError> {
        if store.id() != self.store {
            return ::core::result::Result::Err(ViewModelSyncError::WrongStore);
        }
        let mut changed_count = 0;
        for word in 0..self.dirty_words.len() {
            while self.dirty_words[word] != 0 {
                let bit = self.dirty_words[word].trailing_zeros() as ::core::primitive::usize;
                let changed = match word * 64 + bit {
"#;

const SYNC_END: &str = r#"                    _ => ::core::unreachable!("dirty view model field"),
                };
                self.dirty_words[word] &= !(1 << bit);
                changed_count += ::core::primitive::usize::from(changed);
            }
        }
"#;
pub(super) const PUBLISH: &str = r#"
#[inline(never)]
fn publish(
    store: &mut ::fret_data::DataStore,
    key: ::fret_data::PathId,
    path: &::core::primitive::str,
    privacy: ::fret_data::PathPrivacy,
    value: ::fret_data::UiValue,
) -> ::core::result::Result<::core::primitive::bool, ViewModelSyncError> {
    let rejected = ViewModelSyncError::Rejected(key);
    if store.origin(key) != ::core::option::Option::Some(::fret_data::PathOrigin::Host)
        || store.privacy(key) != ::core::option::Option::Some(privacy) {
        return ::core::result::Result::Err(rejected);
    }
    // A newly interned slot reads as null even when its contract disallows null.
    if ::core::matches!(value, ::fret_data::UiValue::Null) {
        store.try_key::<()>(path).map_err(|_| rejected)?;
    }
    store.try_set(key, value).map_err(|_| rejected)
}
"#;
