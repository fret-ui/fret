//! Raw semantic-token wire handling and legend decoding.
use fret_editor_core::{HighlightSpan, HighlightTokenKind, Rope, StyleClass};
use ls_types::SemanticTokensLegend;
use serde::Deserialize;
use std::sync::Arc;

/// Raw full semantic-token response. The data remains a flat LSP wire array.
#[derive(Debug, Clone, Default, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "camelCase")]
pub struct RawSemanticTokensResponse {
    /// Optional provider result identity.
    pub result_id: Option<String>,
    /// Relative five-tuples.
    pub data: Vec<u32>,
}
/// Raw delta response that avoids the `ls-types 0.0.6` tuple bug.
#[derive(Debug, Clone, Default, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "camelCase")]
pub struct RawSemanticTokensDeltaResponse {
    /// Optional new provider result identity.
    pub result_id: Option<String>,
    /// Ordered replacement operations.
    pub edits: Option<Vec<RawSemanticTokensEdit>>,
    /// Some servers return a full fallback here.
    pub data: Option<Vec<u32>>,
}
/// One raw semantic-token delta operation.
#[derive(Debug, Clone, Default, Deserialize)]
#[non_exhaustive]
#[serde(rename_all = "camelCase")]
pub struct RawSemanticTokensEdit {
    /// Flat-array start.
    pub start: u32,
    /// Number of u32 values removed.
    pub delete_count: u32,
    /// Replacement values.
    pub data: Option<Vec<u32>>,
}
/// Outcome of applying a provider delta.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SemanticDeltaOutcome {
    /// Delta was applied.
    Applied,
    /// The caller must request a fresh full response.
    FallbackToFull,
}
/// One decoded semantic span.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SemanticHighlightSpan {
    /// UTF-8 byte range.
    pub span: HighlightSpan,
    /// Provider token name.
    pub token_type: Arc<str>,
    /// Provider modifier bitset.
    pub modifiers: u32,
}
/// Maps provider legend names into Fret highlight kinds.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct SemanticTokenMapper {
    /// Names whose styling changes metrics.
    pub metric_tokens: Vec<String>,
    /// Overrides by negotiated token name.
    pub kinds: std::collections::HashMap<String, HighlightTokenKind>,
    /// Modifiers that request shaping.
    pub metric_modifiers: Vec<String>,
}
impl Default for SemanticTokenMapper {
    fn default() -> Self {
        Self {
            metric_tokens: Vec::new(),
            kinds: Default::default(),
            metric_modifiers: vec!["declaration".into(), "definition".into()],
        }
    }
}
impl SemanticTokenMapper {
    fn kind(name: &str) -> HighlightTokenKind {
        match name {
            "keyword" | "modifier" => HighlightTokenKind::Keyword,
            "namespace" | "enum" | "typeParameter" | "type" | "class" | "struct" | "interface" => {
                HighlightTokenKind::Type
            }
            "string" | "regexp" => HighlightTokenKind::String,
            "number" => HighlightTokenKind::Number,
            "comment" => HighlightTokenKind::Comment,
            "operator" => HighlightTokenKind::Operator,
            "macro" | "directive" | "decorator" => HighlightTokenKind::Directive,
            "property" | "enumMember" => HighlightTokenKind::TokenRef,
            "event" | "variable" | "parameter" | "function" | "method" => {
                HighlightTokenKind::Identifier
            }
            _ => HighlightTokenKind::Identifier,
        }
    }
}
/// Bounded semantic token state for one document snapshot.
#[derive(Debug, Clone, Default)]
pub struct SemanticTokenBuffer {
    result_id: Option<String>,
    raw_data: Vec<u32>,
    base_revision: u64,
}
impl SemanticTokenBuffer {
    /// Maximum flat payload accepted by a delta.
    pub const MAX_VALUES: usize = 4_000_000;
    /// Current provider result identity.
    #[must_use]
    pub fn result_id(&self) -> Option<&str> {
        self.result_id.as_deref()
    }
    /// Current source revision.
    #[must_use]
    pub const fn base_revision(&self) -> u64 {
        self.base_revision
    }
    /// Current raw flat data.
    #[must_use]
    pub fn raw_data(&self) -> &[u32] {
        &self.raw_data
    }
    /// Replace the baseline only after every tuple validates against this snapshot.
    pub fn apply_full(
        &mut self,
        result_id: Option<String>,
        data: Vec<u32>,
        revision: u64,
        rope: &Rope,
        legend: &SemanticTokensLegend,
    ) -> SemanticDeltaOutcome {
        let mut candidate = Self::default();
        let outcome = candidate.stage_full(result_id, data, revision);
        self.install(candidate, outcome, rope, legend)
    }
    fn install(
        &mut self,
        candidate: Self,
        outcome: SemanticDeltaOutcome,
        rope: &Rope,
        legend: &SemanticTokensLegend,
    ) -> SemanticDeltaOutcome {
        if outcome != SemanticDeltaOutcome::Applied
            || candidate.visit(rope, legend, |_, _, _, _| {}).is_none()
        {
            return SemanticDeltaOutcome::FallbackToFull;
        }
        *self = candidate;
        SemanticDeltaOutcome::Applied
    }
    pub(crate) fn stage_full(
        &mut self,
        result_id: Option<String>,
        data: Vec<u32>,
        revision: u64,
    ) -> SemanticDeltaOutcome {
        if !data.len().is_multiple_of(5) || data.len() > Self::MAX_VALUES {
            return SemanticDeltaOutcome::FallbackToFull;
        }
        self.result_id = result_id;
        self.raw_data = data;
        self.base_revision = revision;
        SemanticDeltaOutcome::Applied
    }
    /// Applies a raw delta while preserving the last known good state on failure.
    pub fn apply_delta(
        &mut self,
        previous_result_id: Option<&str>,
        response: RawSemanticTokensDeltaResponse,
        revision: u64,
        rope: &Rope,
        legend: &SemanticTokensLegend,
    ) -> SemanticDeltaOutcome {
        let mut candidate = Self::default();
        let outcome = candidate.stage_delta(self, previous_result_id, response, revision);
        self.install(candidate, outcome, rope, legend)
    }
    // Read the previous array in place. Only a validated candidate may replace it.
    pub(crate) fn stage_delta(
        &mut self,
        baseline: &Self,
        previous_result_id: Option<&str>,
        response: RawSemanticTokensDeltaResponse,
        revision: u64,
    ) -> SemanticDeltaOutcome {
        if let Some(data) = response.data {
            if response.edits.is_some() {
                return SemanticDeltaOutcome::FallbackToFull;
            }
            return self.stage_full(response.result_id, data, revision);
        }
        if previous_result_id.is_none() || previous_result_id != baseline.result_id.as_deref() {
            return SemanticDeltaOutcome::FallbackToFull;
        }
        let Some(mut edits) = response.edits else {
            return SemanticDeltaOutcome::FallbackToFull;
        };
        edits.sort_by_key(|edit| edit.start);
        let mut cursor = 0usize;
        for edit in &edits {
            let start = edit.start as usize;
            let delete = edit.delete_count as usize;
            let Some(end) = start.checked_add(delete) else {
                return SemanticDeltaOutcome::FallbackToFull;
            };
            if start < cursor || end > baseline.raw_data.len() {
                return SemanticDeltaOutcome::FallbackToFull;
            }
            cursor = end;
        }
        let replacement = edits.iter().try_fold(baseline.raw_data.len(), |len, edit| {
            len.checked_sub(edit.delete_count as usize)?
                .checked_add(edit.data.as_ref().map_or(0, Vec::len))
        });
        let Some(new_len) = replacement else {
            return SemanticDeltaOutcome::FallbackToFull;
        };
        if new_len > Self::MAX_VALUES || !new_len.is_multiple_of(5) {
            return SemanticDeltaOutcome::FallbackToFull;
        }
        let mut out = Vec::with_capacity(new_len);
        let mut at = 0usize;
        for edit in edits {
            let start = edit.start as usize;
            out.extend_from_slice(&baseline.raw_data[at..start]);
            if let Some(data) = edit.data {
                out.extend(data);
            }
            at = start + edit.delete_count as usize;
        }
        out.extend_from_slice(&baseline.raw_data[at..]);
        self.raw_data = out;
        self.result_id = response.result_id;
        self.base_revision = revision;
        SemanticDeltaOutcome::Applied
    }
    /// Decodes relative LSP five-tuples into absolute UTF-8 highlight spans.
    #[must_use]
    pub fn decode(
        &self,
        rope: &Rope,
        legend: &SemanticTokensLegend,
        mapper: &SemanticTokenMapper,
    ) -> Option<Vec<SemanticHighlightSpan>> {
        let mut out = Vec::with_capacity(self.raw_data.len() / 5);
        let names: Vec<Arc<str>> = legend
            .token_types
            .iter()
            .map(|ty| Arc::from(ty.as_str()))
            .collect();
        self.visit(rope, legend, |start, end, kind, modifiers| {
            let token = &names[kind];
            let token_type = token.as_ref();
            let active = legend
                .token_modifiers
                .iter()
                .take(31)
                .enumerate()
                .filter(|(i, _)| modifiers & (1 << i) != 0)
                .map(|(_, m)| m.as_str());
            let mut highlight = HighlightSpan::new(
                start,
                end,
                mapper
                    .kinds
                    .get(token_type)
                    .copied()
                    .unwrap_or_else(|| SemanticTokenMapper::kind(token_type)),
            );
            if mapper.metric_tokens.iter().any(|n| n == token_type)
                || active
                    .into_iter()
                    .any(|name| mapper.metric_modifiers.iter().any(|n| n == name))
            {
                highlight.style = StyleClass::MetricAffecting;
            }
            out.push(SemanticHighlightSpan {
                span: highlight,
                token_type: token.clone(),
                modifiers,
            });
        })?;
        Some(out)
    }
    fn visit(
        &self,
        rope: &Rope,
        legend: &SemanticTokensLegend,
        mut emit: impl FnMut(usize, usize, usize, u32),
    ) -> Option<()> {
        let (mut line, mut character, mut prev_end) = (0u32, 0u32, 0usize);
        for &[dy, dx, len, kind, modifiers] in self.raw_data.as_chunks::<5>().0 {
            line = line.checked_add(dy)?;
            character = if dy == 0 {
                character.checked_add(dx)?
            } else {
                dx
            };
            if [dy, dx, len, kind, modifiers]
                .iter()
                .any(|&n| n > i32::MAX as u32)
                || kind >= 65536
                || kind as usize >= legend.token_types.len()
            {
                return None;
            }
            if len == 0 || modifiers >> legend.token_modifiers.len().min(31) != 0 {
                return None;
            }
            let start =
                crate::codec::strict_position(rope, ls_types::Position::new(line, character))?;
            let end = crate::codec::strict_position(
                rope,
                ls_types::Position::new(line, character.checked_add(len)?),
            )?;
            if start < prev_end || end <= start {
                return None;
            }
            prev_end = end;
            emit(start, end, kind as usize, modifiers);
        }
        Some(())
    }
}

#[test]
fn public_full_and_delta_validate_before_publishing() {
    use SemanticDeltaOutcome::*;
    let rope = Rope::from_text("abc");
    let mut legend: SemanticTokensLegend = serde_json::from_value(
        serde_json::json!({"tokenTypes":["type"],"tokenModifiers":["static"]}),
    )
    .unwrap();
    let mut buffer = SemanticTokenBuffer::default();
    let valid = vec![0, 0, 1, 0, 1];
    assert_eq!(
        buffer.apply_full(Some("good".into()), valid.clone(), 1, &rope, &legend),
        Applied
    );
    for data in [
        vec![0, 0, 0, 0, 0],
        vec![0, 2, 2, 0, 0],
        vec![0, 0, 2, 0, 0, 0, 1, 1, 0, 0],
        vec![0, 0, 1, 1, 0],
        vec![0, 0, 1, 0, 2],
        vec![0, 0, 1, 0, 2_147_483_648],
        vec![0, 0, 1, 65536, 0],
    ] {
        if data[4] == 2_147_483_648 || data[3] == 65536 {
            legend
                .token_types
                .resize(65537, ls_types::SemanticTokenType::TYPE);
            legend
                .token_modifiers
                .resize(32, ls_types::SemanticTokenModifier::STATIC);
        }
        let unchanged = |b: &SemanticTokenBuffer| {
            assert_eq!(b.result_id(), Some("good"));
            assert_eq!(b.raw_data(), valid);
            assert_eq!(b.base_revision(), 1);
        };
        assert_eq!(
            buffer.apply_full(Some("bad".into()), data.clone(), 2, &rope, &legend),
            FallbackToFull
        );
        unchanged(&buffer);
        let response = RawSemanticTokensDeltaResponse {
            edits: Some(vec![RawSemanticTokensEdit {
                start: 0,
                delete_count: 5,
                data: Some(data),
            }]),
            result_id: Some("bad".into()),
            data: None,
        };
        assert_eq!(
            buffer.apply_delta(Some("good"), response, 3, &rope, &legend),
            FallbackToFull
        );
        unchanged(&buffer);
    }
}
