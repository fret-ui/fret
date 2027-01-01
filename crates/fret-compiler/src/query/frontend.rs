//! Parse snapshots live exclusively on the frontend side of the database.
use super::*;
use fret_syntax::{Diagnostic, DiagnosticCode as D, Parse};
/// Strict consumers must check this projection before using recovered headers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrontendStatus {
    /// Complete revision-one module.
    Valid,
    /// Parse recovery produced diagnostics.
    Recovered,
    /// Unsupported grammar revision.
    UnsupportedVersion,
    /// Parser resource limits stopped parsing.
    BudgetExceeded,
}
#[derive(Clone, Debug)]
pub(super) struct Snapshot(pub Arc<Parse>, bool);
impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.0.source() == other.0.source() && self.0.diagnostics() == other.0.diagnostics()
    }
}
impl Snapshot {
    pub fn parse(source: Arc<str>) -> Self {
        let parsed = Arc::new(fret_syntax::parse_shared(source));
        // Fill binder rules are shared with the formatter. Cache the result once
        // per revision, including modules where the parser needed no recovery.
        let invalid_fill = parsed.diagnostics().is_empty()
            && parsed.source().contains("fill")
            && !crate::module_syntax_diagnostics(&parsed).is_empty();
        Self(parsed, invalid_fill)
    }
    pub fn lower(&self, previous: Option<(&Lowered, &str)>) -> Result<Lowered, QueryError> {
        hir::lower_incremental(self.0.cursor(), previous).map_err(QueryError::Arena)
    }
    pub fn status(&self) -> FrontendStatus {
        let ds = self.0.diagnostics();
        if ds.iter().any(|d| {
            matches!(
                d.code(),
                D::ByteLimitExceeded
                    | D::TokenLimitExceeded
                    | D::DepthLimitExceeded
                    | D::ErrorLimitExceeded
            )
        }) {
            FrontendStatus::BudgetExceeded
        } else if ds.iter().any(|d| d.code() == D::UnsupportedGrammarRevision) {
            FrontendStatus::UnsupportedVersion
        } else if !ds.is_empty() || self.1 {
            FrontendStatus::Recovered
        } else {
            FrontendStatus::Valid
        }
    }
}
impl QueryDb {
    /// Borrowable lossless parse snapshot, including recovery diagnostics.
    pub fn parse_file(&mut self, file: FileId) -> Result<Arc<Parse>, QueryError> {
        self.request(|db| Ok(db.snapshot(file)?.0))
    }
    /// Frontend status of this exact input revision.
    pub fn frontend_status(&mut self, file: FileId) -> Result<FrontendStatus, QueryError> {
        self.request(|db| Ok(db.snapshot(file)?.status()))
    }
    /// Returns parser recovery diagnostics only. Strict queries also run
    /// `module_syntax_diagnostics` and may reject invalid fill binders even
    /// when this list is empty.
    pub fn diagnostics(&mut self, file: FileId) -> Result<Arc<[Diagnostic]>, QueryError> {
        Ok(self.parse_file(file)?.diagnostics().into())
    }
    /// Converts parser and fill-binder diagnostics into structured [`CompilerDiagnostic`] records.
    pub(super) fn syntax_diagnostics(
        &mut self,
        file: FileId,
        path: &str,
        role: crate::PackageRole,
    ) -> Result<Vec<CompilerDiagnostic>, QueryError> {
        let parsed = self.parse_file(file)?;
        let mod_source = role == crate::PackageRole::Mod;
        Ok(crate::module_syntax_diagnostics(&parsed)
            .into_iter()
            .map(|diagnostic| diagnostic.into_compiler(path, &parsed, mod_source))
            .collect())
    }
}
