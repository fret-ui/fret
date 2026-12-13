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
    pub fn manifest_all(&self) -> Parsed<BlueprintManifest> {
        #[cfg(feature = "source")]
        let mut manifest = crate::blueprint::source_compile::document_capabilities(&self.source);
        #[cfg(not(feature = "source"))]
        let mut manifest = BlueprintManifest::default();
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
}
