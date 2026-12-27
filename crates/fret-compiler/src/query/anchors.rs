//! Keep locations separate from the stamps of reusable semantic facts.
use super::{CompilerDiagnostic, FileId, Lowered, MemoKey, OwnerId, Q, QueryDb, Value};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub(super) struct DiagnosticAnchor {
    primary: Option<Location>,
    related: Option<Location>,
}

#[derive(Debug, Clone)]
struct Location {
    file: FileId,
    span: Option<(OwnerId, SpanAnchor)>,
}

#[derive(Debug, Clone, Copy)]
enum SpanAnchor {
    Item,
    Record((usize, usize)),
    Relative(u32, u32),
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

    fn anchor(&self, path: &str, span: Option<(u32, u32)>) -> Option<Location> {
        let file = self
            .sources
            .keys()
            .copied()
            .find(|&f| self.file_path(f) == path)?;
        let span = span.and_then(|span| {
            let lower = self.locations(file)?;
            lower.items.items().iter().find_map(|(item, header)| {
                let range = lower.source_map.item(item)?;
                if range.start > span.0 || span.1 > range.end {
                    return None;
                }
                let anchor = if (range.start, range.end) == span {
                    SpanAnchor::Item
                } else if let Some(index) = lower.source_map.diagnostic_index(item, span) {
                    SpanAnchor::Record(index)
                } else {
                    SpanAnchor::Relative(span.0 - range.start, span.1 - range.start)
                };
                Some((OwnerId::new(file, header.key), anchor))
            })
        });
        Some(Location { file, span })
    }

    fn project_span(&self, loc: &Location) -> Option<(u32, u32)> {
        let (owner, anchor) = loc.span?;
        let lower = self.locations(loc.file)?;
        let item = lower.items.item_id(owner.local)?;
        let range = lower.source_map.item(item)?;
        match anchor {
            SpanAnchor::Item => Some((range.start, range.end)),
            SpanAnchor::Record(index) => lower.source_map.diagnostic_span(item, index),
            SpanAnchor::Relative(a, b) => {
                Some((range.start.checked_add(a)?, range.start.checked_add(b)?))
                    .filter(|s| s.1 <= range.end)
            }
        }
    }

    pub(super) fn diagnostic_anchors(&self, value: &Value) -> Box<[Option<DiagnosticAnchor>]> {
        value
            .diagnostics()
            .iter()
            .map(|diag| {
                let primary = self.anchor(&diag.path, diag.span);
                let related = diag
                    .related_spans
                    .first()
                    .and_then(|s| self.anchor(&s.path, Some(s.span)));
                (primary.is_some() || related.is_some())
                    .then_some(DiagnosticAnchor { primary, related })
            })
            .collect()
    }

    pub(super) fn reproject(
        &self,
        key: MemoKey,
        mut value: Value,
        anchors: &[Option<DiagnosticAnchor>],
    ) -> (Value, Box<[Option<DiagnosticAnchor>]>) {
        let mut diags = value.diagnostics().to_vec();
        for (diag, anchor) in diags.iter_mut().zip(anchors) {
            let Some(anchor) = anchor else { continue };
            if let Some(loc) = &anchor.primary {
                diag.path = self.file_path(loc.file);
                diag.span = self.project_span(loc).or(diag.span);
            }
            if let Some(loc) = &anchor.related
                && let Some(mut related) = diag.related_spans.first().cloned()
            {
                related.path = self.file_path(loc.file);
                related.span = self.project_span(loc).unwrap_or(related.span);
                diag.related_spans = related.into();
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
                        .get(&MemoKey::ItemInCtx(
                            Q::ComponentSummary,
                            owner,
                            key.catalog_ctx(),
                        ))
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
