//! Parse snapshots live exclusively on the frontend side of the database.
use super::*;
use fret_syntax::{BuiltinDirective, Diagnostic, DiagnosticCode as D, Parse};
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
pub(super) struct Snapshot(pub Arc<Parse>);
impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.0.source() == other.0.source() && self.0.diagnostics() == other.0.diagnostics()
    }
}
impl Snapshot {
    pub fn parse(source: Arc<str>) -> Self {
        Self(Arc::new(fret_syntax::parse_shared(source)))
    }
    pub fn lower(&self, previous: Option<(&Lowered, &str)>) -> Result<Lowered, QueryError> {
        hir::lower_incremental(self.0.cursor(), previous).map_err(QueryError::Arena)
    }
    // The parser records duplicate local binders without recovering any syntax.
    // Function parameters have a complete HIR validation path, including defaults.
    // Keep all other binder errors (patterns, fills, etc.) on the strict path.
    fn only_duplicate_parameters(&self) -> bool {
        use fret_syntax::SyntaxKind as K;
        let diagnostics = self.0.diagnostics();
        if diagnostics.iter().any(|d| d.code != D::DuplicateBinding) {
            return false;
        }
        let parameters: std::collections::BTreeSet<_> = self
            .0
            .root()
            .descendants()
            .filter(|n| n.kind() == K::FnParam)
            .filter_map(|n| n.children().find(|child| child.kind() == K::LocalBind))
            .map(|n| n.range().start)
            .collect();
        diagnostics
            .iter()
            .all(|d| parameters.contains(&d.range.start))
    }
    pub fn status(&self) -> FrontendStatus {
        let ds = self.0.diagnostics();
        if ds.iter().any(|d| {
            matches!(
                d.code,
                D::ByteLimitExceeded
                    | D::TokenLimitExceeded
                    | D::DepthLimitExceeded
                    | D::ErrorLimitExceeded
            )
        }) {
            FrontendStatus::BudgetExceeded
        } else if ds.iter().any(|d| d.code == D::UnsupportedGrammarRevision) {
            FrontendStatus::UnsupportedVersion
        } else if !ds.is_empty() && !self.only_duplicate_parameters() {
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
    /// Parser diagnostics remain available even when strict queries fail.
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
            .map(|diagnostic| {
                let (code, message, range) = match diagnostic {
                    crate::ModuleSyntaxDiagnostic::Fill { error, range } => {
                        (error.code(), error.message(), range)
                    }
                    crate::ModuleSyntaxDiagnostic::Parser(d) => (
                        if mod_source
                            && d.code == D::ForbiddenSkinDirective
                            && matches!(
                                parsed
                                    .source()
                                    .get(d.range.start as usize..d.range.end as usize)
                                    .and_then(BuiltinDirective::from_name),
                                Some(
                                    BuiltinDirective::Wire
                                        | BuiltinDirective::ItemGroup
                                        | BuiltinDirective::Theme
                                )
                            )
                        {
                            "E507"
                        } else if d.code == D::UnsupportedGrammarRevision {
                            "E102"
                        } else {
                            d.spec_code().unwrap_or("E101")
                        },
                        d.message.as_str(),
                        d.range,
                    ),
                };
                CompilerDiagnostic::error(code, path, Some((range.start, range.end)), message)
            })
            .collect())
    }
}
