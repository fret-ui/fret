#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};
use smol_str::SmolStr;

use super::{CompiledBundleOptions, CompiledModule, CustomTagSpec};
#[cfg(feature = "source")]
use crate::blueprint::SpanCheck;
use crate::blueprint::{Parsed as Result, SourceSpan as Span, UiBlueprint, invalid};
use crate::runtime::FretBundle;
use crate::sandbox::{Checked, Sandbox};

impl CompiledModule {
    /// Prepares a verified App image for retained mounts and virtual row pools.
    pub fn from_verified_bundle(
        bundle: crate::runtime::FretBundle,
        custom_tags: &[CustomTagSpec],
    ) -> Result<Arc<Self>> {
        Self::from_verified_bundle_with_options(
            bundle,
            custom_tags,
            CompiledBundleOptions::default(),
        )
    }

    /// Adapts a verified App with explicit host bindings and row-template identities.
    /// Without a site mapping, controllers can refer to a canonical public entry by name.
    pub fn from_verified_bundle_with_options(
        bundle: crate::runtime::FretBundle,
        custom_tags: &[CustomTagSpec],
        options: CompiledBundleOptions,
    ) -> Result<Arc<Self>> {
        let sandbox = Sandbox::new(
            &options.profile.to_sandbox_policy(),
            options.namespace.as_ref(),
        )?;
        Self::lower_bundle(Arc::default(), custom_tags, sandbox, bundle, Some(options))
            .map(Arc::new)
            .map_err(Into::into)
    }

    /// The verified image containing this module's entries and host ABI.
    pub fn bundle(&self) -> Option<&FretBundle> {
        self.bundle.as_ref()
    }

    pub(crate) fn set_sandbox(&mut self, sandbox: Option<Sandbox>) {
        self.sandbox = sandbox;
    }

    fn lower_bundle(
        source: Arc<UiBlueprint>,
        custom_tags: &[CustomTagSpec],
        sandbox: Option<Sandbox>,
        bundle: crate::runtime::FretBundle,
        options: Option<CompiledBundleOptions>,
    ) -> Checked<Self> {
        super::validation::validate_control_descriptors(custom_tags)?;
        if bundle.header().role != fret_loader::BundleRole::App {
            return Err(invalid(Span::default(), "expected an ABI v1 App bundle").into());
        }
        let entries = bundle
            .entries()
            .map_err(|error| invalid(Span::default(), error.to_string()))?;
        let mut internal_row_entries = FxHashSet::default();
        let mut bundle_row_templates = FxHashMap::<_, std::collections::BTreeMap<_, _>>::default();
        let mut bundle_bindings = None;
        #[cfg(feature = "source")]
        if let Some(compiled) = &source.compilation {
            internal_row_entries.extend(compiled.internal_row_entries.iter().cloned());
        }
        if let Some(options) = options {
            for entry in options.internal_row_entries {
                if !entries.contains_key(&entry) {
                    return Err(
                        invalid(Span::default(), format!("unknown row entry `{entry}`")).into(),
                    );
                }
                internal_row_entries.insert(entry);
            }
            if !options.row_templates.is_empty() {
                bundle
                    .validate_row_template_sites(
                        options.row_templates.iter().map(|mapping| mapping.site),
                    )
                    .map_err(|error| invalid(Span::default(), error.to_string()))?;
            }
            for mapping in options.row_templates {
                if mapping.reference.is_empty() || !entries.contains_key(&mapping.entry) {
                    return Err(invalid(
                        Span::default(),
                        format!("invalid row-template mapping to `{}`", mapping.entry),
                    )
                    .into());
                }
                if bundle_row_templates
                    .entry(mapping.site)
                    .or_default()
                    .insert(mapping.reference, mapping.entry)
                    .is_some()
                {
                    return Err(invalid(
                        Span::default(),
                        "duplicate row-template mapping at a ROM site",
                    )
                    .into());
                }
            }
            for (&ty, fields) in &options.bindings.record_fields {
                if bundle.nominal_kind(ty) != Some(fret_loader::NominalTypeKind::Struct)
                    || bundle.child_count(ty).map(usize::from) != Some(fields.len())
                    || fields.iter().collect::<FxHashSet<_>>().len() != fields.len()
                    || fields.iter().any(String::is_empty)
                {
                    return Err(invalid(
                        Span::default(),
                        format!("invalid host record fields for type {ty}"),
                    )
                    .into());
                }
            }
            bundle_bindings = Some(options.bindings);
        }
        let bundle_entries = entries
            .into_iter()
            .filter(|(name, _)| !internal_row_entries.contains(name))
            .map(|(name, owner)| {
                (
                    name,
                    source.compiled_node_span((owner, 0)).unwrap_or_default(),
                )
            })
            .collect();
        use crate::runtime::BundleError;
        bundle
            .validate_control_anatomy(custom_tags, |site| source.compiled_node_span(site))
            .map_err(|error| -> crate::sandbox::ValidationIssue {
                match error {
                    BundleError::ControlPart(part) => crate::BlueprintError::from(part).into(),
                    error => invalid(Span::default(), error.to_string()).into(),
                }
            })?;
        use crate::lowering::types;
        #[cfg(feature = "source")]
        let type_tables = if let Some(compiled) = &source.compilation {
            types::bundle_types(custom_tags, &source, &compiled.host_types)?
        } else {
            types::registered_types(custom_tags)?
        };
        #[cfg(not(feature = "source"))]
        let type_tables = types::registered_types(custom_tags)?;
        Ok(Self {
            source,
            sandbox,
            custom_tags: custom_tags.to_vec(),
            bundle: Some(bundle),
            bundle_entries,
            bundle_bindings,
            bundle_row_templates,
            internal_row_entries,
            type_tables,
        })
    }

    /// Whether the named entry can be mounted by the host.
    pub fn is_entry_template(&self, name: &str) -> bool {
        self.bundle_entries.contains_key(name)
    }

    pub(super) fn is_row_pool_template(&self, name: &str) -> bool {
        self.is_entry_template(name) || self.internal_row_entries.contains(name)
    }

    /// Names of host-mountable entries, including re-exports. Internal row entries are excluded.
    pub fn entry_template_names(&self) -> Vec<&str> {
        self.bundle_entries.keys().map(SmolStr::as_str).collect()
    }

    pub(super) fn entry_template_name(&self, name: &str) -> Option<&str> {
        self.bundle_entries
            .get_key_value(name)
            .map(|(name, _)| name.as_str())
    }

    #[cfg(feature = "source")]
    pub(super) fn lower(
        source: Arc<UiBlueprint>,
        custom_tags: &[CustomTagSpec],
        sandbox: Option<Sandbox>,
    ) -> Checked<Self> {
        let compilation = source
            .compilation
            .as_ref()
            .ok_or_else(|| invalid(Span::default(), "expected compiled @fret(1) source"))?;
        Span::default().ensure(
            source.declarations.as_slice() == compilation.declarations.as_ref(),
            "compiled source declarations were edited; recompile the source document",
        )?;
        let bundle =
            FretBundle::from_fretb(&compilation.bytes, &fret_loader::MountProfile::default())
                .map_err(|error| invalid(Span::default(), error.to_string()))?
                .with_source_metadata(
                    compilation.global_sources.clone(),
                    compilation.standalone_file.is_some(),
                    Arc::clone(&compilation.emit_spans),
                );
        Self::lower_bundle(source, custom_tags, sandbox, bundle, None)
    }

    #[cfg(not(feature = "source"))]
    pub(super) fn lower(
        _source: Arc<UiBlueprint>,
        _custom_tags: &[CustomTagSpec],
        _sandbox: Option<Sandbox>,
    ) -> Checked<Self> {
        Err(invalid(
            Span::default(),
            "compiling source requires the `source` feature",
        )
        .into())
    }
}
