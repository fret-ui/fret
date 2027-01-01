//! Attach compiler-owned module provenance to verified ROM owners.

use std::collections::BTreeMap;

use smol_str::SmolStr;

use super::{SourceCompilation, invalid};
use crate::{BlueprintError, runtime::FretBundle};

pub(super) fn from_compiler(sources: &BTreeMap<u16, String>) -> BTreeMap<u16, SmolStr> {
    crate::collect_btree_map(
        sources
            .iter()
            .map(|(&owner, path)| (owner, SmolStr::new(path))),
    )
}

pub(super) fn verify(
    compilation: &SourceCompilation,
    bundle: &FretBundle,
) -> Result<(), BlueprintError> {
    let owners = bundle
        .source_global_names()
        .map_err(|error| invalid(Default::default(), error.to_string()))?;
    if !owners
        .into_iter()
        .map(|(id, _)| id)
        .eq(compilation.global_sources.keys().copied())
    {
        return Err(invalid(
            Default::default(),
            "verified bundle's global owners do not match compiler provenance",
        ));
    }
    Ok(())
}
