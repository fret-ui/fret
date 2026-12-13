use super::CompiledModule;
use crate::blueprint::{BlueprintManifest, ManifestEntry, Parsed, SourceSpan as Span, invalid};

impl CompiledModule {
    /// Describes the host contract and the selected entry of the compiled image.
    pub fn manifest(&self, template: &str) -> Parsed<BlueprintManifest> {
        let span = *self
            .bundle_entries
            .get(template)
            .ok_or_else(|| invalid(Span::default(), format!("unknown template `{template}`")))?;
        let mut manifest = self.manifest_all()?;
        manifest
            .templates
            .retain(|entry| entry.name == template && entry.span == span);
        Ok(manifest)
    }

    /// Describes all compiled entries and the module's host declarations.
    /// Cooked images include extern authority and actions with recoverable host names.
    pub fn manifest_all(&self) -> Parsed<BlueprintManifest> {
        let mut manifest = self.host_manifest()?;
        for (name, &span) in &self.bundle_entries {
            if !manifest
                .templates
                .iter()
                .any(|entry| entry.name == *name && entry.span == span)
            {
                manifest.templates.push(ManifestEntry {
                    name: name.clone(),
                    span,
                    channel: None,
                    instance_local: false,
                    local_declaration: None,
                });
            }
        }
        Ok(manifest)
    }

    fn host_manifest(&self) -> Parsed<BlueprintManifest> {
        #[cfg(feature = "source")]
        if !self.source.declarations.is_empty() {
            return Ok(crate::blueprint::source_compile::document_capabilities(
                &self.source,
            ));
        }
        let mut manifest = BlueprintManifest::default();
        let Some(bundle) = self.bundle() else {
            return Ok(manifest);
        };
        let entry = |name: &str| ManifestEntry {
            name: name.into(),
            span: Span::default(),
            channel: None,
            instance_local: false,
            local_declaration: None,
        };
        for external in bundle
            .externs()
            .map_err(|error| invalid(Span::default(), error.to_string()))?
        {
            let path = entry(external.name);
            if !external.is_read_only() {
                manifest.write_paths.push(path.clone());
            }
            manifest.read_paths.push(path);
        }
        manifest.actions.extend(
            self.bundle_actions()
                .into_iter()
                .filter_map(|action| action.name.map(entry)),
        );
        Ok(manifest)
    }
}
