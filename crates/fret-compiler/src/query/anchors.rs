//! Keep locations separate from the stamps of reusable semantic facts.
use super::{CompilerDiagnostic, FileId, Lowered, MemoKey, OwnerId, Q, QueryDb, Value};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(super) struct DiagnosticAnchor {
    file: FileId,
    owner: Option<OwnerId>,
    record: Option<(usize, usize)>,
}

impl Value {
    fn diagnostics(&self) -> &[CompilerDiagnostic] {
        match self {
            Self::ModuleScope(v) => &v.diagnostics,
            Self::ModuleItemTable(v) => &v.diagnostics,
            Self::ModuleDiagnostics(v) => v,
            Self::CompSummary(v) => &v.diagnostics,
            Self::ModuleSema(v) => &v.diagnostics,
            Self::CompiledLib(v) => &v.diagnostics,
            Self::Report(v) => v.diagnostics(),
            _ => &[],
        }
    }
}

impl QueryDb {
    fn locations(&self, file: FileId) -> Option<&Lowered> {
        match &self.memos.get(&MemoKey::File(Q::Lower, file))?.value {
            Value::Lower(lower, _) => Some(lower),
            _ => None,
        }
    }

    pub(super) fn diagnostic_anchors(&self, value: &Value) -> Box<[DiagnosticAnchor]> {
        value
            .diagnostics()
            .iter()
            .map(|diag| {
                let file = self
                    .sources
                    .keys()
                    .copied()
                    .find(|&f| self.file_path(f) == diag.path)?;
                let mut anchor = DiagnosticAnchor {
                    file,
                    owner: None,
                    record: None,
                };
                if let Some(span) = diag.span
                    && let Some(lower) = self.locations(file)
                {
                    for (item, header) in lower.items.items().iter() {
                        let range = lower.source_map.item(item)?;
                        if range.start <= span.0 && span.1 <= range.end {
                            anchor.owner = Some(OwnerId::new(file, header.key));
                            if (range.start, range.end) != span {
                                anchor.record = lower.source_map.diagnostic_index(item, span);
                            }
                            break;
                        }
                    }
                }
                Some(anchor)
            })
            .collect::<Option<Box<[_]>>>()
            .unwrap_or_default()
    }

    pub(super) fn reproject(
        &self,
        mut value: Value,
        anchors: &[DiagnosticAnchor],
    ) -> (Value, Box<[DiagnosticAnchor]>) {
        let mut diags = value.diagnostics().to_vec();
        for (diag, anchor) in diags.iter_mut().zip(anchors) {
            diag.path = self.file_path(anchor.file);
            if let Some(owner) = anchor.owner
                && let Some(lower) = self.locations(anchor.file)
                && let Some(item) = lower.items.item_id(owner.local)
            {
                diag.span = match anchor.record {
                    Some(index) => lower.source_map.diagnostic_span(item, index),
                    None => lower.source_map.item(item).map(|r| (r.start, r.end)),
                };
            }
        }
        if diags == value.diagnostics() {
            return (value, anchors.into());
        }
        if !matches!(value, Value::Report(_)) {
            crate::sema::sort_dedup_diagnostics(&mut diags);
        }
        match &mut value {
            Value::ModuleScope(v) => Arc::make_mut(v).diagnostics = diags,
            Value::ModuleItemTable(v) => Arc::make_mut(v).diagnostics = diags,
            Value::ModuleDiagnostics(v) => *v = diags.into(),
            Value::CompSummary(v) => Arc::make_mut(v).diagnostics = diags,
            Value::ModuleSema(v) => {
                let module = Arc::make_mut(v);
                module.diagnostics = diags;
                if let Some(Value::ModuleItemTable(table)) = self
                    .memos
                    .get(&MemoKey::File(Q::ModuleItemTable, module.file))
                    .map(|m| &m.value)
                {
                    module.items = table.clone();
                }
            }
            Value::CompiledLib(v) => {
                let lib = Arc::make_mut(v);
                lib.diagnostics = diags;
                for (&owner, summary) in &mut lib.components {
                    if let Some(Value::CompSummary(current)) = self
                        .memos
                        .get(&MemoKey::Item(Q::ComponentSummary, owner))
                        .map(|m| &m.value)
                    {
                        *summary = current.clone();
                    }
                }
                lib.digest = super::library::compute_library_digest(lib);
                lib.digest_u64 = u64::from_le_bytes(lib.digest[..8].try_into().unwrap_or_default());
            }
            Value::Report(v) => Arc::make_mut(v).diagnostics = diags,
            _ => {}
        }
        let anchors = self.diagnostic_anchors(&value);
        (value, anchors)
    }
}
