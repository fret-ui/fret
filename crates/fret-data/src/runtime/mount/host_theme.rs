//! Sparse host overrides live between inherited root themes and lexical scopes.
use super::{
    MountedBundle,
    pools::{Address, OwnedToken, Pools, Token},
    vm,
};
use crate::UiValue;
use fret_core::layout::Length;
use fret_render::Color;
use smol_str::SmolStr;
use std::{collections::BTreeMap, sync::Arc};

/// A replacement set of root token overrides. Keys may include a leading dollar sign.
/// Repeated keys use the last supplied value. Validation occurs on publication.
#[derive(Debug, Clone, Default, PartialEq)]
#[non_exhaustive]
pub struct HostThemePatch {
    entries: BTreeMap<SmolStr, PatchValue>,
}

#[derive(Debug, Clone, PartialEq)]
enum PatchValue {
    Value(UiValue),
    Dp(f32),
}

impl HostThemePatch {
    /// Creates an empty patch.
    pub fn new() -> Self {
        Self::default()
    }
    /// Overrides a token by its qualified schema path.
    pub fn with_token(self, key: impl Into<SmolStr>, value: UiValue) -> Self {
        self.insert(key, PatchValue::Value(value))
    }
    fn insert(mut self, key: impl Into<SmolStr>, value: PatchValue) -> Self {
        let key = key.into();
        let key = key.strip_prefix('$').map(SmolStr::new).unwrap_or(key);
        self.entries.insert(key, value);
        self
    }
    /// Overrides a linear RGBA color.
    pub fn with_color(self, key: impl Into<SmolStr>, value: Color) -> Self {
        self.with_token(key, UiValue::Color(value))
    }
    /// Overrides a dimension without resolving its unit.
    pub fn with_length(self, key: impl Into<SmolStr>, value: Length) -> Self {
        self.with_token(key, UiValue::Length(value))
    }
    /// Overrides a dp length, resolved at the reader's lexical density.
    pub fn with_dp(self, key: impl Into<SmolStr>, value: f32) -> Self {
        self.insert(key, PatchValue::Dp(value))
    }
    /// Overrides an integer token.
    pub fn with_int(self, key: impl Into<SmolStr>, value: i64) -> Self {
        self.with_token(key, UiValue::I64(value))
    }
    /// Overrides a string token.
    pub fn with_str(self, key: impl Into<SmolStr>, value: impl Into<SmolStr>) -> Self {
        self.with_token(key, UiValue::Str(Arc::from(value.into().as_str())))
    }
    /// Overrides a numeric token.
    pub fn with_number(self, key: impl Into<SmolStr>, value: f64) -> Self {
        self.with_token(key, UiValue::F64(value))
    }
    /// Overrides a boolean token.
    pub fn with_bool(self, key: impl Into<SmolStr>, value: bool) -> Self {
        self.with_token(key, UiValue::Bool(value))
    }
    /// Returns the number of distinct overrides.
    pub fn len(&self) -> usize {
        self.entries.len()
    }
    /// Returns true if the patch has no overrides.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

// Keep the name beside the relocated address so a replacement image can reorder slots.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RootStyle {
    pub(super) patch: Option<Arc<BTreeMap<Address, (SmolStr, OwnedToken)>>>,
    pub(super) lexical_count: usize,
    pub(super) scale: Option<f32>,
}

impl RootStyle {
    pub(super) fn relocate(&self, pools: &Pools) -> Self {
        let mut result = self.clone();
        if let Some(entries) = &self.patch {
            if entries.iter().all(|(&address, (key, token))| {
                pools.matches_token_key(address, key)
                    && pools
                        .tokens
                        .get(&address)
                        .is_some_and(|v| v.tag == token.tag())
            }) {
                return result;
            }
            let next: BTreeMap<_, _> = entries
                .values()
                .filter_map(|(key, token)| {
                    let address = pools.address(key)?;
                    (pools.tokens.get(&address)?.tag == token.tag())
                        .then(|| (address, (key.clone(), token.clone())))
                })
                .collect();
            result.patch = (!next.is_empty()).then(|| Arc::new(next));
        }
        result
    }
}

impl Pools {
    pub(super) fn address(&self, key: &str) -> Option<Address> {
        if key.starts_with('$') {
            return None;
        }
        self.token_names
            .get(key)
            .copied()
            .or_else(|| {
                self.tokens
                    .keys()
                    .copied()
                    .find(|&address| self.matches_token_key(address, key))
            })
            .filter(|address| address.0 >= 2 && self.tokens.contains_key(address))
    }
}

impl MountedBundle {
    pub(crate) fn root_style(&self) -> &RootStyle {
        &self.bundle.root_style
    }

    pub(crate) fn resolve_patch(&self, patch: HostThemePatch) -> Result<RootStyle, String> {
        let pools = &self.bundle.pools;
        let mut entries = BTreeMap::new();
        for (key, value) in patch.entries {
            let address = pools
                .address(&key)
                .ok_or_else(|| format!("unknown or read-only theme token `{key}`"))?;
            let tag = pools.tokens[&address].tag;
            let token = encode(tag, value)
                .ok_or_else(|| format!("invalid value for theme token `{key}`"))?;
            entries.insert(address, (key, token));
        }
        Ok(RootStyle {
            patch: (!entries.is_empty()).then(|| Arc::new(entries)),
            ..self.bundle.root_style.clone()
        })
    }
}

fn encode(tag: u8, value: PatchValue) -> Option<OwnedToken> {
    let bits = match value {
        PatchValue::Dp(n) if tag == 1 && n.is_finite() => {
            u64::from(fret_loader::LEN_TAG_DP) << 32 | u64::from(n.to_bits())
        }
        PatchValue::Dp(_) => return None,
        PatchValue::Value(value) => match (tag, value) {
            (0, UiValue::Color(color)) => {
                let [r, g, b, a] = color.to_array();
                fret_loader::verify_static_rgba_slot(
                    [r, g, b, a],
                    fret_loader::BundleRole::App,
                    true,
                )
                .ok()?;
                return Some(OwnedToken::Packed(Token {
                    tag,
                    words: [r * a, g * a, b * a, a].map(f32::to_bits),
                }));
            }
            (1, UiValue::Length(length)) => {
                let vm::LengthValue::Unit(unit, n) = vm::LengthValue::from_core(length).ok()?
                else {
                    return None;
                };
                u64::from(unit.tag()) << 32 | u64::from(n.to_bits())
            }
            (2 | 6, UiValue::F64(n)) if n.is_finite() => n.to_bits(),
            (4, UiValue::F64(n)) if (0.0..=1.0).contains(&n) => n.to_bits(),
            (5, UiValue::F64(n)) if n.is_finite() && n > 0.0 => n.to_bits(),
            (7, UiValue::F64(n)) if n.is_finite() && n >= 0.0 => n.to_bits(),
            (3, UiValue::I64(n)) => n as u64,
            (8, UiValue::Bool(b)) => u64::from(b),
            (9, UiValue::Str(text)) => return Some(OwnedToken::Text(text)),
            _ => return None,
        },
    };
    Some(OwnedToken::Packed(Token {
        tag,
        words: [bits as u32, (bits >> 32) as u32, 0, 0],
    }))
}
