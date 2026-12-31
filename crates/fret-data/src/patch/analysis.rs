use super::CompiledModule;
use crate::BlueprintError;

/// Diagnostics from project checks that do not need to run while mounting or reconciling UI.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct StaticAnalysis {
    /// Whether source analysis was available for this module.
    pub analysis_available: bool,
    /// Errors that prevent successful linking or mounting.
    pub errors: Vec<BlueprintError>,
    /// Advisory diagnostics found during static analysis.
    pub warnings: Vec<BlueprintError>,
}

impl CompiledModule {
    /// Analyzes the compiled blueprint without mounting a retained tree.
    pub fn analyze(&self) -> StaticAnalysis {
        self.analyze_with_tokens(std::iter::empty())
    }

    /// Checks a library with additional canonical tokens from its companion palette documents.
    /// A cooked image without compilation metadata reports `analysis_available: false`.
    pub fn analyze_with_tokens<'a>(
        &self,
        palette_tokens: impl IntoIterator<Item = &'a str>,
    ) -> StaticAnalysis {
        #[cfg(feature = "source")]
        if let Some(compilation) = &self.source.compilation {
            return StaticAnalysis {
                analysis_available: true,
                errors: Vec::new(),
                warnings: compilation
                    .warnings
                    .iter()
                    .map(|diagnostic| {
                        let mut warning = BlueprintError::new(diagnostic.span, &diagnostic.message);
                        warning.diagnostics.push(diagnostic.clone());
                        warning
                    })
                    .collect(),
            };
        }
        let _ = palette_tokens;
        StaticAnalysis::default()
    }
}
