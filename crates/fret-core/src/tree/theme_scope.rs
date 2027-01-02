use crate::tree::NodeCapabilities as Caps;
use fret_render::Color;
use rustc_hash::{FxHashMap, FxHashSet};
use slotmap::{SlotMap, SparseSecondaryMap};
use smallvec::SmallVec;

use crate::layout::{Length, ViewportMetrics};
use crate::runtime::{
    InkSlotId, LayoutNodeFlags as Flags, LexicalScopeFrame, MetricField, NodeTypographySlots,
    TextMetrics, TextMetricsPool, ThemeContextId, ThemeScopeEntry, ThemeScopeId, ThemeScopePool,
    TokenSchemaId, TokenSlotId,
};
use crate::text::{FontWeight, LineHeight, ResolvedTextStyle, TextVerticalAlign};
use crate::{DirtyFlags, NodeId, TreeError, UiTree, UiValue};

pub use crate::runtime::{ThemeMetricValue, ThemeScopeDiff};

use super::{NodeLinks, slot_index, text_scratch::TextEffects, update_sparse};

/// Authored foreground color intent for text and icons.
///
/// Separates explicit rendered-host inheritance (`.inherit`) from explicit transparency
/// (`.transparent`) and concrete RGBA colors without breaking `NodeStyle::text_color`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum TextColorSpec {
    /// Inherit foreground ink from the rendered-host typography chain (or `@portal` baseline).
    #[default]
    Inherit,
    /// Explicitly paint with `Color::TRANSPARENT`, overriding inherited ink.
    Transparent,
    /// Explicitly paint with a concrete linear RGBA color, overriding inherited ink.
    Explicit(Color),
}

impl TextColorSpec {
    /// Returns the explicit linear RGBA color when not inheriting.
    pub const fn explicit_color(self) -> Option<Color> {
        match self {
            Self::Inherit => None,
            Self::Transparent => Some(Color::TRANSPARENT),
            Self::Explicit(color) => Some(color),
        }
    }

    /// Reports whether this color specification inherits from the rendered host.
    pub const fn is_inherit(self) -> bool {
        matches!(self, Self::Inherit)
    }

    /// Reports whether this color specification explicitly requests transparent ink.
    pub const fn is_transparent(self) -> bool {
        matches!(self, Self::Transparent)
    }
}

impl From<Color> for TextColorSpec {
    fn from(color: Color) -> Self {
        Self::Explicit(color)
    }
}

type Token = (TokenSchemaId, TokenSlotId);

/// A preferred or limiting dimension read from a lexical theme token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ThemeLayoutProperty {
    /// Preferred width.
    Width,
    /// Preferred height.
    Height,
    /// Minimum width.
    MinWidth,
    /// Minimum height.
    MinHeight,
    /// Maximum width.
    MaxWidth,
    /// Maximum height.
    MaxHeight,
}

#[derive(Debug, Default)]
struct ThemeGeometrySpines(Vec<u64>);

impl ThemeGeometrySpines {
    fn contains(&self, id: NodeId) -> bool {
        let index = slot_index(id);
        self.0
            .get(index / 64)
            .is_some_and(|word| word & (1 << (index % 64)) != 0)
    }

    fn insert(&mut self, id: NodeId) -> bool {
        let index = slot_index(id);
        let word = index / 64;
        if word >= self.0.len() {
            self.0.resize(word + 1, 0);
        }
        let mask = 1 << (index % 64);
        let previously_marked = self.0[word] & mask != 0;
        self.0[word] |= mask;
        !previously_marked
    }

    fn remove(&mut self, id: NodeId) {
        let index = slot_index(id);
        if let Some(word) = self.0.get_mut(index / 64) {
            *word &= !(1 << (index % 64));
        }
    }
}

impl ThemeLayoutProperty {
    const ALL: [Self; 6] = [
        Self::Width,
        Self::Height,
        Self::MinWidth,
        Self::MinHeight,
        Self::MaxWidth,
        Self::MaxHeight,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Width => "width",
            Self::Height => "height",
            Self::MinWidth => "min-width",
            Self::MinHeight => "min-height",
            Self::MaxWidth => "max-width",
            Self::MaxHeight => "max-height",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Typography {
    own: NodeTypographySlots,
    effective: NodeTypographySlots,
    reset: bool,
    // A style-only foreground can later be claimed by a compiled projection.
    style_color: bool,
}

#[derive(Debug)]
struct FrozenTypography {
    slots: NodeTypographySlots,
    viewport: Option<ViewportMetrics>,
    tokens: [Option<ThemeMetricValue>; 10],
    foreground: Option<Color>,
    effects: TextEffects,
    decoration: Option<crate::text::TextDecoration>,
    render_mode: Option<fret_render::TextRenderMode>,
    optical_control: Option<bool>,
    vertical_align: Option<TextVerticalAlign>,
}

#[derive(Debug, Default)]
pub(crate) struct ThemeScopes {
    scopes: ThemeScopePool,
    anchors: SparseSecondaryMap<NodeId, ThemeScopeId>,
    hosts: FxHashMap<ThemeScopeId, NodeId>,
    lexical_parents: SparseSecondaryMap<NodeId, NodeId>,
    lexical_children: SparseSecondaryMap<NodeId, SmallVec<[NodeId; 2]>>,
    portal_roots: FxHashSet<NodeId>,
    metrics: TextMetricsPool,
    typography: SparseSecondaryMap<NodeId, Typography>,
    render_modes: SparseSecondaryMap<NodeId, fret_render::TextRenderMode>,
    layout: SparseSecondaryMap<NodeId, [Option<(Token, Length)>; 6]>,
    geometry_spines: ThemeGeometrySpines,
    contrast_sources: FxHashMap<ThemeScopeId, [u64; 4]>,
    contrast_readers: SparseSecondaryMap<NodeId, (Option<ThemeScopeId>, bool)>,
    tokens: FxHashMap<(ThemeContextId, Token), ThemeMetricValue>,
    frozen: SparseSecondaryMap<NodeId, FrozenTypography>,
    fonts: FxHashMap<u32, smol_str::SmolStr>,
    locales: FxHashMap<u16, smol_str::SmolStr>,
    walk: Vec<(NodeId, usize)>,
    revisits: Vec<(NodeId, ThemeScopeId)>,
    // Index token readers by the field's receiver scope, before schema masking.
    // Switching a schema can then change its provider without rebuilding the index.
    metric_readers: FxHashMap<ThemeScopeId, FxHashMap<NodeId, [u64; 4]>>,
    metric_scopes: SparseSecondaryMap<NodeId, SmallVec<[ThemeScopeId; 1]>>,
    projected_roots: Vec<NodeId>,
}

impl ThemeScopes {
    #[cfg(debug_assertions)]
    pub(crate) fn retired(&self, id: NodeId) -> bool {
        !self.anchors.contains_key(id)
            && !self.lexical_parents.contains_key(id)
            && !self.lexical_children.contains_key(id)
            && !self.portal_roots.contains(&id)
            && !self.metric_scopes.contains_key(id)
            && !self.typography.contains_key(id)
            && !self.render_modes.contains_key(id)
            && !self.layout.contains_key(id)
            && !self.frozen.contains_key(id)
            && !self.contrast_readers.contains_key(id)
            && !self.geometry_spines.contains(id)
    }

    fn forget_metric_reader(&mut self, id: NodeId) {
        if let Some(scopes) = self.metric_scopes.remove(id) {
            for scope in scopes {
                if let Some(readers) = self.metric_readers.get_mut(&scope) {
                    readers.remove(&id);
                    if readers.is_empty() {
                        self.metric_readers.remove(&scope);
                    }
                }
            }
        }
    }

    fn index_metric_reader(
        &mut self,
        id: NodeId,
        metrics: TextMetrics,
        links: &SlotMap<NodeId, NodeLinks>,
    ) {
        macro_rules! subscribe {
            ($(($field:ident, $flag:ident)),+ $(,)?) => { $(
                if let MetricField::Token(schema, _) = metrics.$field
                    && let Some(scope) = self.typography_token_scope(id, Flags::$flag, links) {
                    let mask = self.metric_readers.entry(scope).or_default().entry(id).or_default();
                    if *mask == [0; 4] {
                        self.metric_scopes.entry(id).expect("live text").or_default().push(scope);
                    }
                    mask[usize::from(schema.0 / 64)] |= 1 << (schema.0 % 64);
                }
            )+ };
        }
        subscribe!(
            (font_family, OVERRIDE_FONT_FAMILY),
            (font_size, OVERRIDE_FONT_SIZE),
            (font_weight, OVERRIDE_FONT_WEIGHT),
            (line_height, OVERRIDE_LINE_HEIGHT),
            (text_align, OVERRIDE_TEXT_ALIGN),
            (font_style, OVERRIDE_FONT_STYLE),
            (font_numeric, OVERRIDE_FONT_NUMERIC),
            (letter_spacing, OVERRIDE_LETTER_SPACING),
            (lang, OVERRIDE_LANG),
            (overflow_wrap, OVERRIDE_OVERFLOW_WRAP)
        );
    }

    // A child shadows only the schemas selected by its own stack.
    fn resolve_contrast(&self, mut scope: ThemeScopeId) -> bool {
        if self.contrast_sources.is_empty() {
            return false;
        }
        let mut hidden = [0u64; 4];
        while let Some(entry) = self.scopes.get(scope) {
            if self.contrast_sources.get(&scope).is_some_and(|sources| {
                sources
                    .iter()
                    .zip(hidden)
                    .any(|(&bits, mask)| bits & !mask != 0)
            }) {
                return true;
            }
            for (mask, own) in hidden.iter_mut().zip(entry.schema_mask()) {
                *mask |= own;
            }
            let Some(parent) = entry.parent else { break };
            scope = parent;
        }
        false
    }

    pub(crate) fn lexical_parent(
        &self,
        id: NodeId,
        links: &SlotMap<NodeId, NodeLinks>,
    ) -> Option<NodeId> {
        let physical = links.get(id)?.parent;
        self.lexical_parents.get(id).copied().or(physical)
    }

    pub(super) fn has_lexical_children(&self, id: NodeId) -> bool {
        self.lexical_children
            .get(id)
            .is_some_and(|children| !children.is_empty())
    }

    fn rendered_parent(&self, id: NodeId, links: &SlotMap<NodeId, NodeLinks>) -> Option<NodeId> {
        links.get(id)?.parent
    }

    fn is_portal_root(&self, id: NodeId) -> bool {
        !self.portal_roots.is_empty() && self.portal_roots.contains(&id)
    }

    fn lexical_ancestry<'a>(
        &'a self,
        id: NodeId,
        links: &'a SlotMap<NodeId, NodeLinks>,
    ) -> impl Iterator<Item = NodeId> + 'a {
        std::iter::successors(Some(id), |&id| self.lexical_parent(id, links)).take(links.len())
    }

    fn remove_lexical_parent(&mut self, id: NodeId) {
        if let Some(parent) = self.lexical_parents.remove(id)
            && let Some(children) = self.lexical_children.get_mut(parent)
        {
            children.retain(|&mut child| child != id);
            if children.is_empty() {
                self.lexical_children.remove(parent);
            }
        }
    }

    fn scope(&self, id: NodeId, links: &SlotMap<NodeId, NodeLinks>) -> Option<ThemeScopeId> {
        (!self.anchors.is_empty()).then_some(())?;
        self.lexical_ancestry(id, links)
            .find_map(|node| self.anchors.get(node).copied())
    }

    pub(crate) fn context_for_schema(
        &self,
        scope: ThemeScopeId,
        schema: TokenSchemaId,
    ) -> Option<ThemeContextId> {
        self.scopes.context_for_schema(scope, schema)
    }

    fn enclosing_theme_baseline(
        &self,
        id: NodeId,
        lexical_parent_scope: Option<ThemeScopeId>,
        links: &SlotMap<NodeId, NodeLinks>,
    ) -> NodeTypographySlots {
        if let Some(scope) = lexical_parent_scope
            && let Some(entry) = self.scopes.get(scope)
        {
            return entry.theme_baseline;
        }
        let root = self.lexical_ancestry(id, links).last().unwrap_or(id);
        (root != id)
            .then(|| self.typography.get(root).map(|entry| entry.effective))
            .flatten()
            .unwrap_or_default()
    }

    fn theme_baseline_for(
        &self,
        id: NodeId,
        links: &SlotMap<NodeId, NodeLinks>,
    ) -> NodeTypographySlots {
        let anchor = self.anchors.get(id).copied();
        let lexical_parent_scope = self
            .lexical_parent(id, links)
            .and_then(|parent| self.scope(parent, links));
        if let Some(scope) = anchor.or(lexical_parent_scope)
            && let Some(entry) = self.scopes.get(scope)
        {
            return entry.theme_baseline;
        }
        let root = self.lexical_ancestry(id, links).last().unwrap_or(id);
        (root != id)
            .then(|| self.typography.get(root).map(|entry| entry.effective))
            .flatten()
            .unwrap_or_default()
    }

    fn typography_token_scope(
        &self,
        id: NodeId,
        flag: Flags,
        links: &SlotMap<NodeId, NodeLinks>,
    ) -> Option<ThemeScopeId> {
        if self.lexical_parents.is_empty() {
            return self.scope(id, links);
        }
        // A field declared on this side of a slot uses the receiver's lexical
        // scope. Crossing a slot changes the receiver to its rendered host.
        let mut receiver = id;
        let mut cursor = Some(id);
        while let Some(node) = cursor {
            if self.is_portal_root(node)
                || self.typography.get(node).is_some_and(|entry| {
                    entry.reset || self.metrics.present(entry.own.metrics_id).contains(flag)
                })
            {
                break;
            }
            cursor = self.rendered_parent(node, links);
            if self.lexical_parents.contains_key(node)
                && let Some(host) = cursor
            {
                receiver = host;
            }
        }
        self.scope(receiver, links)
    }

    fn inherited(&self, id: NodeId, links: &SlotMap<NodeId, NodeLinks>) -> NodeTypographySlots {
        if self.typography.is_empty() && self.scopes.is_empty() {
            return NodeTypographySlots::default();
        }
        let mut cursor = Some(id);
        let mut steps = 0;
        let limit = links.len();
        while let Some(node) = cursor {
            if steps >= limit {
                break;
            }
            steps += 1;
            if let Some(entry) = self.typography.get(node) {
                return entry.effective;
            }
            if self.is_portal_root(node) {
                return self.theme_baseline_for(node, links);
            }
            cursor = self.rendered_parent(node, links);
        }
        NodeTypographySlots::default()
    }

    fn projected(&self, id: NodeId, links: &SlotMap<NodeId, NodeLinks>) -> NodeTypographySlots {
        self.frozen
            .get(id)
            .map_or_else(|| self.inherited(id, links), |frozen| frozen.slots)
    }

    fn token(&self, scope: Option<ThemeScopeId>, token: Token) -> Option<ThemeMetricValue> {
        let context = scope
            .filter(|_| token.0.0 > 1)
            .and_then(|id| self.scopes.context_for_schema(id, token.0));
        context
            .and_then(|ctx| self.tokens.get(&(ctx, token)))
            .or_else(|| self.tokens.get(&(ThemeContextId(0), token)))
            .copied()
    }

    fn release_scope(&mut self, mut id: ThemeScopeId) {
        while !self.hosts.contains_key(&id) {
            let Some(entry) = self.scopes.remove_leaf(id) else {
                return;
            };
            self.contrast_sources.remove(&id);
            let Some(parent) = entry.parent else { return };
            id = parent;
        }
    }

    fn remove_anchor(&mut self, node: NodeId) -> bool {
        let Some(scope) = self.anchors.remove(node) else {
            return false;
        };
        if self.hosts.get(&scope) == Some(&node) {
            self.hosts.remove(&scope);
        } else {
            self.scopes.release(scope);
        }
        self.release_scope(scope);
        true
    }

    pub(crate) fn text_relative_lengths(
        &self,
        id: NodeId,
        links: &SlotMap<NodeId, NodeLinks>,
    ) -> [bool; 2] {
        let slots = self.inherited(id, links);
        let Some(metrics) = self.metrics.get(slots.metrics_id) else {
            return [false; 2];
        };
        let mut uses = [false; 2];
        for (field, flag) in [
            (metrics.font_size, Flags::OVERRIDE_FONT_SIZE),
            (metrics.letter_spacing, Flags::OVERRIDE_LETTER_SPACING),
        ] {
            let length = match field {
                MetricField::Literal(length) => length,
                MetricField::Token(schema, slot) => {
                    let scope = self.typography_token_scope(id, flag, links);
                    let Some(ThemeMetricValue::Length(length)) = self.token(scope, (schema, slot))
                    else {
                        continue;
                    };
                    length
                }
            };
            match length {
                Length::Rem(_) => uses[0] = true,
                Length::Vw(_) | Length::Vh(_) | Length::Vmin(_) | Length::Vmax(_) => uses[1] = true,
                _ => {}
            }
        }
        uses
    }

    pub(super) fn is_typography_reset(&self, id: NodeId) -> bool {
        self.typography.get(id).is_some_and(|t| t.reset)
    }

    pub(super) fn frozen_decoration(&self, id: NodeId) -> Option<crate::text::TextDecoration> {
        self.frozen.get(id)?.decoration
    }

    pub(super) fn resolve_render_mode(
        &self,
        id: NodeId,
        leaf_mode: fret_render::TextRenderMode,
        links: &SlotMap<NodeId, NodeLinks>,
    ) -> Option<fret_render::TextRenderMode> {
        if let Some(frozen) = self.frozen.get(id) {
            return frozen.render_mode;
        }
        if self.render_modes.is_empty() {
            return None;
        }
        let mut cursor = Some(id);
        let mut remaining = links.len();
        while let Some(node) = cursor {
            if remaining == 0 {
                break;
            }
            remaining -= 1;
            if let Some(&mode) = self.render_modes.get(node) {
                return Some(mode);
            }
            if node == id && leaf_mode != fret_render::TextRenderMode::Auto {
                return Some(leaf_mode);
            }
            if self.is_typography_reset(node) || self.is_portal_root(node) {
                break;
            }
            cursor = self.rendered_parent(node, links);
        }
        None
    }

    pub(crate) fn resolve_text_style<'a>(
        &'a self,
        id: NodeId,
        links: &SlotMap<NodeId, NodeLinks>,
        viewport: ViewportMetrics,
        mut style: ResolvedTextStyle<'a>,
    ) -> ResolvedTextStyle<'a> {
        if let Some(mode) = self.resolve_render_mode(id, style.render_mode, links) {
            style.render_mode = mode;
        }
        let slots = self.projected(id, links);
        let Some(metrics) = self.metrics.get(slots.metrics_id) else {
            return style;
        };
        let present = self.metrics.present(slots.metrics_id);
        let frozen = self.frozen.get(id);
        let viewport = frozen.and_then(|style| style.viewport).unwrap_or(viewport);
        macro_rules! field {
            ($name:ident, $flag:ident, $variant:ident, $index:literal) => {
                field!($name, $flag, $variant, $index, Some)
            };
            ($name:ident, $flag:ident, $variant:ident, $index:literal,$decode:expr) => {
                if present.contains(Flags::$flag) {
                    match metrics.$name {
                        MetricField::Literal(value) => Some(value),
                        MetricField::Token(schema, slot) => match frozen.map_or_else(
                            || {
                                let scope = self.typography_token_scope(id, Flags::$flag, links);
                                self.token(scope, (schema, slot))
                            },
                            |row| row.tokens[$index],
                        ) {
                            Some(ThemeMetricValue::$variant(value)) => ($decode)(value),
                            _ => None,
                        },
                    }
                } else {
                    None
                }
            };
        }
        if let Some(family) = field!(font_family, OVERRIDE_FONT_FAMILY, FontFamily, 0)
            && let Some(name) = self.fonts.get(&family)
        {
            style.font_family = name;
        }
        if let Some(px) = field!(font_size, OVERRIDE_FONT_SIZE, Length, 1)
            .and_then(|length| text_length(length, viewport))
        {
            style.font_size = px.max(1.0);
        }
        if let Some(weight) = field!(font_weight, OVERRIDE_FONT_WEIGHT, Number, 2) {
            style.font_weight = FontWeight::new(weight);
        }
        if let Some(height) = field!(line_height, OVERRIDE_LINE_HEIGHT, Number, 3, |n| Some(
            LineHeight::FontSizeRelative(n)
        )) && TextMetrics::valid_line_height(height)
        {
            style.line_height = height;
        }
        if let Some(align) = field!(text_align, OVERRIDE_TEXT_ALIGN, Alignment, 4) {
            style.alignment = align;
        }
        if let Some(slant) = field!(font_style, OVERRIDE_FONT_STYLE, FontStyle, 5) {
            style.font_style = slant;
        }
        if let Some(tabular) = field!(font_numeric, OVERRIDE_FONT_NUMERIC, Bool, 6) {
            style.tabular_nums = tabular;
        }
        if let Some(px) = field!(letter_spacing, OVERRIDE_LETTER_SPACING, Length, 7)
            .and_then(|length| text_length(length, viewport))
        {
            style.letter_spacing = px;
        }
        if let Some(locale) = field!(lang, OVERRIDE_LANG, Locale, 8) {
            style.locale = locale.and_then(|locale| self.locales.get(&locale));
        }
        if let Some(wrap) = field!(overflow_wrap, OVERRIDE_OVERFLOW_WRAP, OverflowWrap, 9) {
            style.overflow_wrap = wrap;
        }
        style
    }
}

fn text_length(length: Length, viewport: ViewportMetrics) -> Option<f32> {
    let [width, height] = viewport.size;
    let px = match length {
        Length::Px(px) => px,
        Length::Rem(rem) => viewport.root_font_size * rem,
        Length::Vw(part) => width * (part / 100.0),
        Length::Vh(part) => height * (part / 100.0),
        Length::Vmin(part) => width.min(height) * (part / 100.0),
        Length::Vmax(part) => width.max(height) * (part / 100.0),
        _ => return None,
    };
    px.is_finite().then_some(px)
}

impl TextMetrics {
    /// Store a finite positive line box in resolved pixels.
    pub fn set_absolute_line_height(&mut self, pixels: f32) -> bool {
        if !pixels.is_finite() || pixels <= 0.0 {
            return false;
        }
        self.line_height = MetricField::Literal(LineHeight::Absolute(pixels));
        true
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BatchTypographySeed {
    parent_inherited: NodeTypographySlots,
    depends_on_tokens: bool,
    foreground_metrics: Option<(u32, u32)>,
    seeded_foreground: bool,
}

impl BatchTypographySeed {
    pub(super) const fn depends_on_tokens(self) -> bool {
        self.depends_on_tokens
    }

    pub(super) const fn seeded_foreground(self) -> bool {
        self.seeded_foreground
    }
}

impl UiTree {
    /// Returns the winning font size with its authored unit, after typography inheritance
    /// and lexical theme resolution.
    pub fn effective_font_size(&self, id: NodeId) -> Option<Length> {
        let scopes = &self.theme_scopes;
        let slots = scopes.projected(id, &self.links);
        let length = scopes.metrics.get(slots.metrics_id).and_then(|metrics| {
            scopes
                .metrics
                .present(slots.metrics_id)
                .contains(Flags::OVERRIDE_FONT_SIZE)
                .then_some(())?;
            match metrics.font_size {
                MetricField::Literal(size) => Some(size),
                MetricField::Token(schema, slot) => match scopes.frozen.get(id).map_or_else(
                    || {
                        let scope = scopes.typography_token_scope(
                            id,
                            Flags::OVERRIDE_FONT_SIZE,
                            &self.links,
                        );
                        scopes.token(scope, (schema, slot))
                    },
                    |row| row.tokens[1],
                ) {
                    Some(ThemeMetricValue::Length(size)) => Some(size),
                    _ => None,
                },
            }
        });
        length.or_else(|| self.text_style(id).map(|style| style.font_size))
    }

    /// Returns the winning font family stack after typography inheritance and lexical theme
    /// resolution.
    pub fn effective_font_family(&self, id: NodeId) -> Option<&str> {
        let scopes = &self.theme_scopes;
        let slots = scopes.projected(id, &self.links);
        let family = scopes.metrics.get(slots.metrics_id).and_then(|metrics| {
            scopes
                .metrics
                .present(slots.metrics_id)
                .contains(Flags::OVERRIDE_FONT_FAMILY)
                .then_some(())?;
            let font_id = match metrics.font_family {
                MetricField::Literal(font_id) => font_id,
                MetricField::Token(schema, slot) => match scopes.frozen.get(id).map_or_else(
                    || {
                        let scope = scopes.typography_token_scope(
                            id,
                            Flags::OVERRIDE_FONT_FAMILY,
                            &self.links,
                        );
                        scopes.token(scope, (schema, slot))
                    },
                    |row| row.tokens[0],
                ) {
                    Some(ThemeMetricValue::FontFamily(font_id)) => font_id,
                    _ => return None,
                },
            };
            scopes.fonts.get(&font_id).map(smol_str::SmolStr::as_str)
        });
        family.or_else(|| self.text_style(id).map(|style| style.font_family.as_str()))
    }

    /// Reserves room for new lexical scopes, including slots released by retiring nodes.
    /// A scope borrowed by a survivor remains charged until its last holder leaves.
    pub fn reserve_theme_scope_replacement(
        &mut self,
        count: usize,
        retires: impl Fn(NodeId) -> bool,
    ) -> bool {
        let theme = &mut self.theme_scopes;
        if count <= theme.scopes.available() {
            return theme.scopes.reserve_replacement(count, |_| false, |_| 0);
        }
        let mut released_refs = FxHashMap::<ThemeScopeId, u32>::default();
        for (node, &scope) in &theme.anchors {
            if theme.hosts.get(&scope) != Some(&node) && retires(node) {
                *released_refs.entry(scope).or_default() += 1;
            }
        }
        theme.scopes.reserve_replacement(
            count,
            |scope| theme.hosts.get(&scope).is_none_or(|&node| retires(node)),
            |scope| released_refs.get(&scope).copied().unwrap_or_default(),
        )
    }

    /// Releases an anchor already admitted for retirement in this publication.
    #[doc(hidden)]
    pub fn release_retiring_theme_anchor(&mut self, node: NodeId) {
        if self.theme_scopes.remove_anchor(node) {
            self.refresh_theme_subtree_if_used(node);
        }
    }

    /// Checks that a theme boundary can be installed after releasing the mount's old anchor.
    #[doc(hidden)]
    pub fn can_replace_theme_anchor(&self, root: NodeId, previous: Option<ThemeScopeId>) -> bool {
        self.links.contains_key(root)
            && self.theme_scopes.anchors.get(root).is_none_or(|&scope| {
                previous == Some(scope) && self.theme_scopes.hosts.get(&scope) == Some(&root)
            })
    }

    /// Installs a theme boundary under the nearest enclosing lexical scope.
    /// The host supplies the already composed token table and its exact override mask.
    pub fn mount_theme_scope(
        &mut self,
        root: NodeId,
        context: ThemeContextId,
        overridden_schemas: [u64; 4],
    ) -> Option<ThemeScopeId> {
        self.kind(root)?;
        if self.theme_scopes.anchors.contains_key(root)
            || self.is_exiting_snapshot(root)
            || overridden_schemas[0] & 3 != 0
        {
            return None;
        }
        let parent = self
            .theme_scopes
            .lexical_parent(root, &self.links)
            .and_then(|node| self.node_theme_scope(node));
        let theme_baseline = if self.theme_scopes.is_portal_root(root) {
            self.theme_scopes
                .enclosing_theme_baseline(root, parent, &self.links)
        } else {
            self.theme_scopes.inherited(root, &self.links)
        };
        let id = self.theme_scopes.scopes.insert(ThemeScopeEntry {
            ctx: context,
            parent,
            overridden_schemas,
            theme_baseline,
            paint_dynamic_subs: None,
        })?;
        self.note(root, Caps::THEME);
        self.theme_scopes.hosts.insert(id, root);
        let contrast = self.theme_scopes.resolve_contrast(id);
        self.theme_scopes.scopes.set_high_contrast(id, contrast);
        self.theme_scopes.anchors.insert(root, id);
        self.reserve_theme_anchor_walk();
        self.note_theme_scope_changed(id);
        self.refresh_theme_subtree_if_used(root);
        Some(id)
    }

    /// Removes a lexical theme boundary while preserving its node and typography.
    pub fn unmount_theme_scope(&mut self, root: NodeId) -> bool {
        let theme = &mut self.theme_scopes;
        let Some(scope) = theme.anchors.get(root).copied() else {
            return false;
        };
        if theme.hosts.get(&scope) != Some(&root) || self.is_exiting_snapshot(root) {
            return false;
        }
        // Capture lexical descendants (including live portals and projected slots) BEFORE
        // detaching the theme anchor, then arm subtree appearance snap via lexical ancestry.
        self.note_theme_scope_changed(scope);
        self.theme_scopes.remove_anchor(root);
        self.note_subtree_appearance_snap(root);
        self.refresh_theme_subtree(root, true);
        true
    }

    /// Makes a projected root inherit themes from its authored parent. `None` restores
    /// tree-parent inheritance. The link follows boundary installs and removals on the parent.
    pub fn set_node_theme_parent(&mut self, root: NodeId, parent: Option<NodeId>) -> bool {
        if !self.links.contains_key(root)
            || self.is_exiting_snapshot(root)
            || self.theme_scopes.lexical_parents.get(root).copied() == parent
            || parent.or_else(|| self.parent(root)).is_some_and(|parent| {
                !self.links.contains_key(parent)
                    || self
                        .theme_scopes
                        .lexical_ancestry(parent, &self.links)
                        .any(|id| id == root)
            })
        {
            return false;
        }
        let theme = &mut self.theme_scopes;
        theme.remove_lexical_parent(root);
        if let Some(parent) = parent
            && let Some(children) = theme.lexical_children.entry(parent)
        {
            self.links[parent].note(Caps::THEME);
            self.links[root].note(Caps::THEME);
            children.or_default().push(root);
            theme.lexical_parents.insert(root, parent);
        }
        self.refresh_theme_subtree_if_used(root);
        true
    }

    /// Applies a component or repeated body's ROM theme index at a lexical subtree entry.
    /// The resolved scope remains live while the entry exists, including during exit.
    /// The frame is valid within the mount that assigned its scope IDs.
    pub fn bind_node_theme_frame(
        &mut self,
        root: NodeId,
        frame: &LexicalScopeFrame,
        local_theme_idx: u8,
    ) -> bool {
        let Some(scope) = frame.resolve(local_theme_idx) else {
            return false;
        };
        if !self.links.contains_key(root) || self.is_exiting_snapshot(root) {
            return false;
        }
        let previous = self.theme_scopes.anchors.get(root).copied();
        if previous == Some(scope)
            || previous.is_some_and(|id| self.theme_scopes.hosts.get(&id) == Some(&root))
            || !self.theme_scopes.scopes.retain(scope)
        {
            return false;
        }
        self.note(root, Caps::THEME);
        self.theme_scopes.anchors.insert(root, scope);
        self.reserve_theme_anchor_walk();
        if let Some(previous) = previous {
            self.theme_scopes.scopes.release(previous);
            self.theme_scopes.release_scope(previous);
            self.note_theme_scope_changed(scope);
        }
        self.refresh_theme_subtree_if_used(root);
        true
    }

    fn reserve_theme_anchor_walk(&mut self) {
        self.theme_scopes
            .revisits
            .reserve(self.theme_scopes.anchors.len());
    }

    /// Resolves the nearest active theme scope through lexical ancestry.
    pub fn node_theme_scope(&self, node: NodeId) -> Option<ThemeScopeId> {
        self.theme_scopes.scope(node, &self.links)
    }

    pub(crate) fn in_lexical_theme_subtree(&self, node: NodeId, root: NodeId) -> bool {
        self.theme_scopes
            .lexical_ancestry(node, &self.links)
            .any(|id| id == root)
    }

    pub(crate) fn in_lexical_theme_subtrees(
        &self,
        node: NodeId,
        roots: &FxHashSet<NodeId>,
    ) -> bool {
        self.theme_scopes
            .lexical_ancestry(node, &self.links)
            .any(|id| roots.contains(&id))
    }

    pub(crate) fn node_in_theme_scope(&self, node: NodeId, target: ThemeScopeId) -> bool {
        let mut current = self.node_theme_scope(node);
        while let Some(id) = current {
            if id == target {
                return true;
            }
            current = self.theme_scopes.scopes.get(id).and_then(|e| e.parent);
        }
        false
    }

    pub(crate) fn node_in_theme_scopes(
        &self,
        node: NodeId,
        targets: &FxHashSet<ThemeScopeId>,
    ) -> bool {
        let mut current = self.node_theme_scope(node);
        while let Some(id) = current {
            if targets.contains(&id) {
                return true;
            }
            current = self.theme_scopes.scopes.get(id).and_then(|e| e.parent);
        }
        false
    }

    /// Returns the active lexical context for template paint at this node.
    pub fn node_theme_context(&self, node: NodeId) -> Option<ThemeContextId> {
        Some(
            self.theme_scopes
                .scopes
                .get(self.node_theme_scope(node)?)?
                .ctx,
        )
    }

    /// Resolves a token schema through nested lexical theme overrides.
    pub fn node_theme_context_for_schema(
        &self,
        node: NodeId,
        schema: TokenSchemaId,
    ) -> Option<ThemeContextId> {
        if schema.0 <= 1 {
            return None;
        }
        self.theme_scopes
            .scopes
            .context_for_schema(self.node_theme_scope(node)?, schema)
    }

    /// Installs a typed token value in a host-supplied context. Publish table edits by switching
    /// the affected scopes to a new context with the corresponding diff.
    pub fn set_theme_metric_token(
        &mut self,
        context: ThemeContextId,
        schema: TokenSchemaId,
        slot: TokenSlotId,
        value: ThemeMetricValue,
    ) -> bool {
        let valid = match value {
            ThemeMetricValue::Length(length) => {
                text_length(length, ViewportMetrics::new([1.0; 2])).is_some()
            }
            ThemeMetricValue::Number(value) => value.is_finite(),
            ThemeMetricValue::FontStyle(crate::text::FontStyle::Oblique(Some(angle))) => {
                angle.is_finite()
            }
            _ => true,
        };
        if !valid || schema.0 <= 1 && context != ThemeContextId(0) {
            return false;
        }
        let key = (context, (schema, slot));
        if self.theme_scopes.tokens.get(&key) == Some(&value) {
            return false;
        }
        self.theme_scopes.tokens.insert(key, value);
        self.invalidate_global_paint();
        true
    }

    /// Installs the family name for a compiled font index. Register families before mounting text.
    pub fn register_theme_font_family(&mut self, id: u32, family: impl Into<smol_str::SmolStr>) {
        if let std::collections::hash_map::Entry::Vacant(entry) = self.theme_scopes.fonts.entry(id)
        {
            entry.insert(family.into());
            self.invalidate_global_paint();
        }
    }

    /// Installs a language tag for a compiled locale index. Register languages before mounting text.
    pub fn register_theme_locale(&mut self, id: u16, locale: impl Into<smol_str::SmolStr>) {
        if let std::collections::hash_map::Entry::Vacant(entry) =
            self.theme_scopes.locales.entry(id)
        {
            entry.insert(locale.into());
            self.invalidate_global_paint();
        }
    }

    /// Looks up a previously registered tree-local font family ID without allocating.
    pub fn theme_font_family_id(&self, name: &str) -> Option<u32> {
        self.theme_scopes
            .fonts
            .iter()
            .find(|(_, existing)| existing.as_str() == name)
            .map(|(&id, _)| id)
    }

    /// Returns a tree-local font family ID, reusing registrations for the same name.
    pub fn intern_theme_font_family(&mut self, name: &str) -> Option<u32> {
        if let Some(id) = self.theme_font_family_id(name) {
            return Some(id);
        }
        let families = &mut self.theme_scopes.fonts;
        let id = families.keys().copied().max().unwrap_or(0).checked_add(1)?;
        families.insert(id, name.into());
        self.invalidate_global_paint();
        Some(id)
    }

    /// Looks up a previously registered tree-local locale ID without allocating.
    pub fn theme_locale_id(&self, name: &str) -> Option<u16> {
        self.theme_scopes
            .locales
            .iter()
            .find(|(_, existing)| existing.as_str() == name)
            .map(|(&id, _)| id)
    }

    /// Returns a tree-local locale ID, reusing registrations for the same language.
    pub fn intern_theme_locale(&mut self, name: &str) -> Option<u16> {
        if let Some(id) = self.theme_locale_id(name) {
            return Some(id);
        }
        let locales = &mut self.theme_scopes.locales;
        let id = locales.keys().copied().max().unwrap_or(0).checked_add(1)?;
        locales.insert(id, name.into());
        self.invalidate_global_paint();
        Some(id)
    }

    /// Publishes an inheritable glyph raster mode override (`text_render_mode`) at a node.
    /// Inherited along rendered-host ancestry and stops at `typography_boundary: .reset` and `@portal`.
    pub fn set_node_text_render_mode(
        &mut self,
        id: NodeId,
        mode: Option<fret_render::TextRenderMode>,
    ) {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return;
        }
        if mode.is_some() {
            self.note(id, Caps::THEME);
        }
        if update_sparse(&mut self.theme_scopes.render_modes, id, mode) {
            self.mark_subtree_paint(id);
            self.mark_dirty(id, DirtyFlags::PAINT);
            if !self.children(id).is_empty() || self.theme_scopes.has_lexical_children(id) {
                self.dirty_visuals = true;
                self.invalidate_global_paint();
            }
        }
    }

    /// Resolves the effective inherited `TextRenderMode` at a node, preserving a direct
    /// non-`Auto` `TextStyle::render_mode` override over ancestors while yielding to the
    /// node's own `set_node_text_render_mode`.
    pub fn resolve_node_text_render_mode(&self, id: NodeId) -> fret_render::TextRenderMode {
        let leaf = self
            .text_style(id)
            .map_or(fret_render::TextRenderMode::Auto, |style| style.render_mode);
        self.theme_scopes
            .resolve_render_mode(id, leaf, &self.links)
            .unwrap_or(leaf)
    }

    /// Sets the eleven inheritable fields selected by `overrides` at a lexical node.
    /// The foreground slot can refer to a static, token, or dynamic ink.
    pub fn set_node_typography(
        &mut self,
        id: NodeId,
        metrics: TextMetrics,
        ink: InkSlotId,
        overrides: Flags,
    ) -> bool {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return false;
        }
        let overrides = overrides & Flags::TYPOGRAPHY_OVERRIDES;
        if overrides.is_empty() && !self.theme_scopes.typography.contains_key(id) {
            return false;
        }
        let pool = &mut self.theme_scopes.metrics;
        if pool
            .intern_masked(TextMetrics::default(), Flags::empty())
            .is_none()
        {
            return false;
        }
        let metrics = metrics.inherit(TextMetrics::default(), overrides);
        let Some(metrics_id) = pool.intern_masked(metrics, overrides) else {
            return false;
        };
        let color_ink = if overrides.contains(Flags::OVERRIDE_COLOR) {
            ink
        } else {
            InkSlotId::default()
        };
        let next = NodeTypographySlots {
            metrics_id,
            color_ink,
        };
        self.links[id].note(Caps::TYPOGRAPHY);
        let Some(entry) = self.theme_scopes.typography.entry(id) else {
            return false;
        };
        let entry = entry.or_default();
        let claimed = std::mem::take(&mut entry.style_color);
        if entry.own == next {
            return claimed;
        }
        let previous = entry.own.color_ink;
        let previous_metrics = entry.own.metrics_id;
        let geometry = (pool.present(previous_metrics) - Flags::OVERRIDE_COLOR)
            != (overrides - Flags::OVERRIDE_COLOR)
            || pool.get(previous_metrics) != Some(&metrics);
        entry.own = next;
        if overrides.is_empty() && !entry.reset {
            self.theme_scopes.typography.remove(id);
        }
        if previous != color_ink {
            self.release_projected_foreground(id, previous);
        }
        self.refresh_typography_change(id, geometry);
        true
    }

    /// Projects evaluated typography. An authored foreground follows the node's
    /// current visual color, including motion samples, through a retained dynamic ink.
    pub fn project_node_typography(
        &mut self,
        id: NodeId,
        metrics: TextMetrics,
        overrides: Flags,
    ) -> bool {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return false;
        }
        let previous = self
            .theme_scopes
            .typography
            .get(id)
            .map_or(InkSlotId::default(), |entry| entry.own.color_ink);
        let ink = if overrides.contains(Flags::OVERRIDE_COLOR) {
            let Some(ink) = self.projected_foreground_ink(id, previous) else {
                return false;
            };
            ink
        } else {
            InkSlotId::default()
        };
        let changed = self.set_node_typography(id, metrics, ink, overrides);
        if !changed
            && self
                .theme_scopes
                .typography
                .get(id)
                .is_none_or(|entry| entry.own.color_ink != ink)
        {
            self.release_projected_foreground(id, ink);
        }
        changed
    }

    pub(super) fn begin_batch_typography(&self, parent: NodeId) -> BatchTypographySeed {
        let parent_inherited = self.theme_scopes.inherited(parent, &self.links);
        let depends_on_tokens = self
            .theme_scopes
            .metrics
            .get(parent_inherited.metrics_id)
            .is_some_and(|metrics| metrics.depends_on([u64::MAX; 4]));
        BatchTypographySeed {
            parent_inherited,
            depends_on_tokens,
            foreground_metrics: None,
            seeded_foreground: false,
        }
    }

    // Fresh slots have neither descendants nor previous ink ownership. Seed both
    // own and effective slots in O(1) using the batch's cached parent inheritance.
    pub(super) fn seed_display_foreground_batched(
        &mut self,
        id: NodeId,
        batch: &mut BatchTypographySeed,
    ) {
        let (own_metrics_id, effective_metrics_id) = if let Some(pair) = batch.foreground_metrics {
            pair
        } else {
            let pool = &mut self.theme_scopes.metrics;
            let defaults = TextMetrics::default();
            if pool.intern_masked(defaults, Flags::empty()).is_none() {
                return;
            }
            let Some(own_metrics) = pool.intern_masked(defaults, Flags::OVERRIDE_COLOR) else {
                return;
            };
            let parent_metrics_id = batch.parent_inherited.metrics_id;
            let parent_metrics = pool.get(parent_metrics_id).copied().unwrap_or_default();
            let parent_present = pool.present(parent_metrics_id);
            let effective_metrics = pool
                .intern_masked(parent_metrics, parent_present | Flags::OVERRIDE_COLOR)
                .unwrap_or(parent_metrics_id);
            let pair = (own_metrics, effective_metrics);
            batch.foreground_metrics = Some(pair);
            pair
        };
        if let Some(color_ink) = self.projected_foreground_ink(id, InkSlotId::default()) {
            batch.seeded_foreground = true;
            self.links[id].note(Caps::TYPOGRAPHY);
            self.theme_scopes.typography.insert(
                id,
                Typography {
                    own: NodeTypographySlots::new(own_metrics_id, color_ink),
                    effective: NodeTypographySlots::new(effective_metrics_id, color_ink),
                    reset: false,
                    style_color: true,
                },
            );
        }
    }

    pub(super) fn ensure_projected_foreground_color(&mut self, id: NodeId) {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return;
        }
        if self
            .node_typography_ink(id)
            .is_some_and(|ink| self.owns_projected_foreground(id, ink))
        {
            return;
        }
        let color = self.styles.visual[id].text_color;
        if matches!(self.set_node_text_color_spec(id, color.into()), Ok(true))
            && let Some(entry) = self.theme_scopes.typography.get_mut(id)
        {
            entry.style_color = true;
        }
    }

    pub(crate) fn invalidate_projected_foreground(&mut self, id: NodeId) {
        if self
            .theme_scopes
            .typography
            .get(id)
            .is_some_and(|entry| self.owns_projected_foreground(id, entry.own.color_ink))
            && (!self.children(id).is_empty()
                || self.theme_scopes.has_lexical_children(id)
                || self.is_theme_host(id))
        {
            self.invalidate_paint_content();
        }
    }

    /// Resets inheritance to the active theme host's typography, before applying this node's overrides.
    pub fn set_node_typography_reset(&mut self, id: NodeId, reset: bool) -> bool {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return false;
        }
        if !reset && !self.theme_scopes.typography.contains_key(id) {
            return false;
        }
        self.note(id, Caps::TYPOGRAPHY);
        let Some(entry) = self.theme_scopes.typography.entry(id) else {
            return false;
        };
        let entry = entry.or_default();
        if entry.reset == reset {
            return false;
        }
        entry.reset = reset;
        if !reset && entry.own == NodeTypographySlots::default() {
            self.theme_scopes.typography.remove(id);
        }
        self.refresh_typography_change(id, true);
        true
    }

    /// Returns the resolved 8-byte rendered-host [`NodeTypographySlots`] for `id`.
    pub fn node_typography_slots(&self, id: NodeId) -> NodeTypographySlots {
        if !self.links.contains_key(id) {
            return NodeTypographySlots::default();
        }
        self.theme_scopes.projected(id, &self.links)
    }

    /// Updates `id`'s authored foreground color intent (`.inherit`, `.transparent`, or explicit
    /// RGBA color) while preserving all other typography metric overrides.
    pub fn set_node_text_color_spec(
        &mut self,
        id: NodeId,
        spec: TextColorSpec,
    ) -> Result<bool, TreeError> {
        self.kind(id).ok_or(TreeError::MissingNode)?;
        if self.is_exiting_snapshot(id) {
            return Ok(false);
        }
        let (metrics, overrides) = self.theme_scopes.typography.get(id).map_or(
            (TextMetrics::default(), Flags::empty()),
            |entry| {
                let metrics_id = entry.own.metrics_id;
                (
                    self.theme_scopes
                        .metrics
                        .get(metrics_id)
                        .copied()
                        .unwrap_or_default(),
                    self.theme_scopes.metrics.present(metrics_id),
                )
            },
        );
        match spec {
            TextColorSpec::Inherit => {
                let mut changed = self.styles.visual[id].text_color != Color::BLACK;
                if changed {
                    self.styles.visual[id].text_color = Color::BLACK;
                    self.mark_dirty(id, DirtyFlags::PAINT);
                }
                if overrides.contains(Flags::OVERRIDE_COLOR) {
                    changed |= self.set_node_typography(
                        id,
                        metrics,
                        InkSlotId::default(),
                        overrides - Flags::OVERRIDE_COLOR,
                    );
                }
                Ok(changed)
            }
            TextColorSpec::Transparent | TextColorSpec::Explicit(_) => {
                let color = spec.explicit_color().unwrap_or(Color::TRANSPARENT);
                let color_changed = self.styles.visual[id].text_color != color;
                if color_changed {
                    self.set_paint_property(id, "color", UiValue::Color(color))?;
                }
                let projected =
                    self.project_node_typography(id, metrics, overrides | Flags::OVERRIDE_COLOR);
                Ok(color_changed || projected)
            }
        }
    }

    pub(super) fn set_text_color_spec(
        &mut self,
        id: NodeId,
        spec: TextColorSpec,
    ) -> Result<bool, TreeError> {
        self.set_node_text_color_spec(id, spec)
    }

    /// Returns `id`'s authored foreground color intent (`.inherit`, `.transparent`, or explicit).
    pub fn node_text_color_spec(&self, id: NodeId) -> TextColorSpec {
        let Some(entry) = self.theme_scopes.typography.get(id) else {
            return TextColorSpec::Inherit;
        };
        if !self
            .theme_scopes
            .metrics
            .present(entry.own.metrics_id)
            .contains(Flags::OVERRIDE_COLOR)
        {
            return TextColorSpec::Inherit;
        }
        let color = self
            .resolve_foreground_ink(id, entry.own.color_ink)
            .unwrap_or(self.styles.visual[id].text_color);
        if color == Color::TRANSPARENT {
            TextColorSpec::Transparent
        } else {
            TextColorSpec::Explicit(color)
        }
    }

    pub(super) fn typography_token_scope(&self, id: NodeId, flag: Flags) -> Option<ThemeScopeId> {
        self.theme_scopes
            .typography_token_scope(id, flag, &self.links)
    }

    pub(crate) fn set_theme_portal_root(&mut self, id: NodeId, enabled: bool) {
        let changed = if enabled {
            self.note(id, Caps::THEME);
            self.theme_scopes.portal_roots.insert(id)
        } else {
            self.theme_scopes.portal_roots.remove(&id)
        };
        if changed {
            self.refresh_typography_subtree_if_used(id);
        }
    }

    /// Returns the inherited foreground ink for a node that uses scoped typography.
    pub fn node_typography_ink(&self, id: NodeId) -> Option<InkSlotId> {
        let slots = self.theme_scopes.projected(id, &self.links);
        self.theme_scopes
            .metrics
            .present(slots.metrics_id)
            .contains(Flags::OVERRIDE_COLOR)
            .then_some(slots.color_ink)
    }

    // Inheriting text need not have a selector or a registered contrast reader.
    pub(super) fn foreground_high_contrast(&self, id: NodeId) -> bool {
        self.node_theme_scope(id)
            .and_then(|scope| self.theme_scopes.scopes.get(scope))
            .is_some_and(ThemeScopeEntry::is_high_contrast)
    }

    pub(super) fn inherited_foreground_ink(&self, id: NodeId) -> Option<InkSlotId> {
        let theme = &self.theme_scopes;
        let slots = if theme.is_portal_root(id) || theme.typography.get(id).is_some_and(|t| t.reset)
        {
            let parent = theme
                .lexical_parent(id, &self.links)
                .and_then(|p| self.node_theme_scope(p));
            theme.enclosing_theme_baseline(id, parent, &self.links)
        } else {
            theme.inherited(theme.rendered_parent(id, &self.links)?, &self.links)
        };
        theme
            .metrics
            .present(slots.metrics_id)
            .contains(Flags::OVERRIDE_COLOR)
            .then_some(slots.color_ink)
    }

    /// Resolves the inherited foreground ink and its presentation fallback.
    pub fn node_foreground(&self, id: NodeId) -> Color {
        let fallback = self.styles.visual[id].text_color;
        if let Some(frozen) = self.theme_scopes.frozen.get(id) {
            return frozen.foreground.unwrap_or(fallback);
        }
        self.node_typography_ink(id)
            .and_then(|ink| self.resolve_foreground_ink(id, ink))
            .unwrap_or(fallback)
    }

    pub(crate) fn text_effects(&self, id: NodeId) -> TextEffects {
        self.theme_scopes.frozen.get(id).map_or_else(
            || self.resolve_leaf_text_effects(id),
            |frozen| frozen.effects,
        )
    }

    /// Binds a preferred or limiting dimension to a typed length token.
    /// `None` removes the binding and restores the original authored length.
    pub fn bind_node_layout_token(
        &mut self,
        id: NodeId,
        property: ThemeLayoutProperty,
        token: Option<(TokenSchemaId, TokenSlotId)>,
    ) -> bool {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return false;
        }
        let index = property as usize;
        let old = self.theme_scopes.layout.get(id).and_then(|row| row[index]);
        if old.map(|(token, _)| token) == token {
            return false;
        }
        let fallback = old.map_or_else(
            || self.styles.rust_axis_lengths(id)[index % 2][index / 2],
            |(_, length)| length,
        );
        if let Some(token) = token {
            self.note(id, Caps::THEME);
            let Some(entry) = self.theme_scopes.layout.entry(id) else {
                return false;
            };
            entry.or_default()[index] = Some((token, fallback));
            self.mark_theme_geometry_spine(id);
            self.project_layout_token(id, property, token, fallback);
        } else if let Some(row) = self.theme_scopes.layout.get_mut(id) {
            row[index] = None;
            if row.iter().all(Option::is_none) {
                self.theme_scopes.layout.remove(id);
            }
            let _ = self.apply_property(id, property.name(), &UiValue::Length(fallback));
        }
        true
    }

    fn project_layout_token(
        &mut self,
        id: NodeId,
        property: ThemeLayoutProperty,
        token: Token,
        fallback: Length,
    ) {
        let value = match self.theme_scopes.token(self.node_theme_scope(id), token) {
            Some(ThemeMetricValue::Length(length)) => length,
            _ => fallback,
        };
        let _ = self.apply_property(id, property.name(), &UiValue::Length(value));
    }

    /// Registers a contrast selector even when its guarded declarations are inactive.
    #[doc(hidden)]
    pub fn watch_theme_contrast(&mut self, id: NodeId, geometry: bool) {
        if !self.theme_scopes.contrast_readers.contains_key(id) {
            let scope = self.node_theme_scope(id);
            let enabled = scope
                .and_then(|scope| self.theme_scopes.scopes.get(scope))
                .is_some_and(ThemeScopeEntry::is_high_contrast);
            self.note(id, Caps::THEME);
            self.theme_scopes
                .contrast_readers
                .insert(id, (scope, enabled));
        }
        if geometry {
            self.mark_theme_geometry_spine(id);
        }
    }

    /// Constant-time lexical contrast for a registered selector.
    pub fn theme_high_contrast(&self, id: NodeId) -> bool {
        self.theme_scopes
            .contrast_readers
            .get(id)
            .is_some_and(|&(_, enabled)| enabled)
    }

    fn mark_theme_geometry_spine(&mut self, mut id: NodeId) {
        while self.theme_scopes.geometry_spines.insert(id) {
            self.note(id, Caps::THEME);
            let Some(parent) = self.theme_scopes.lexical_parent(id, &self.links) else {
                break;
            };
            id = parent;
        }
    }

    /// Packed theme, typography, layout, and exit flags for a retained node.
    pub fn node_layout_flags(&self, id: NodeId) -> Flags {
        if !self.links.contains_key(id) {
            return Flags::empty();
        }
        let mut flags = self.layout_split_flags(id);
        flags.set(Flags::IS_RTL, self.layout.direction(id).is_rtl());
        flags.set(Flags::IS_PORTAL_ROOT, self.portal_parent(id).is_some());
        flags.set(Flags::IS_EXITING_SNAPSHOT, self.is_exiting_snapshot(id));
        flags.set(
            Flags::USES_LAYOUT_TOKEN,
            self.theme_scopes.layout.contains_key(id),
        );
        flags.set(
            Flags::SUBTREE_USES_THEME_GEOM,
            self.theme_scopes.geometry_spines.contains(id),
        );
        if let Some(entry) = self.theme_scopes.typography.get(id) {
            flags |= self.theme_scopes.metrics.present(entry.own.metrics_id);
        }
        flags
    }

    /// Switches a scope in place. Paint is resolved lazily and geometry follows lexical dependents.
    pub fn switch_theme_scope(
        &mut self,
        scope: ThemeScopeId,
        next: ThemeContextId,
        diff: ThemeScopeDiff,
    ) -> bool {
        let Some(entry) = self.theme_scopes.scopes.get(scope) else {
            return false;
        };
        self.update_theme_scope(scope, next, entry.schema_mask(), diff)
    }

    /// Publishes a theme's token context and schema ownership in the same live scope.
    pub fn update_theme_scope(
        &mut self,
        scope: ThemeScopeId,
        next: ThemeContextId,
        overridden_schemas: [u64; 4],
        diff: ThemeScopeDiff,
    ) -> bool {
        let mut sources = self.theme_contrast_sources(scope);
        for (source, mask) in sources.iter_mut().zip(overridden_schemas) {
            *source &= mask;
        }
        self.update_theme_selection(scope, next, overridden_schemas, sources, diff)
    }

    /// Returns the schemas contributing contrast in this scope's local stack.
    #[doc(hidden)]
    pub fn theme_contrast_sources(&self, scope: ThemeScopeId) -> [u64; 4] {
        self.theme_scopes
            .contrast_sources
            .get(&scope)
            .copied()
            .unwrap_or_default()
    }

    /// Atomically publishes a theme stack and the schemas contributing contrast.
    #[doc(hidden)]
    pub fn update_theme_selection(
        &mut self,
        scope: ThemeScopeId,
        next: ThemeContextId,
        overridden_schemas: [u64; 4],
        contrast: [u64; 4],
        mut diff: ThemeScopeDiff,
    ) -> bool {
        let Some(entry) = self.theme_scopes.scopes.get(scope) else {
            return false;
        };
        let old_mask = entry.schema_mask();
        let old_contrast = self.theme_contrast_sources(scope);
        if overridden_schemas[0] & 3 != 0
            || contrast
                .iter()
                .zip(overridden_schemas)
                .any(|(bits, mask)| bits & !mask != 0)
            || (entry.ctx == next && old_mask == overridden_schemas && old_contrast == contrast)
            || self
                .theme_scopes
                .hosts
                .get(&scope)
                .is_some_and(|&root| self.is_exiting_snapshot(root))
        {
            return false;
        }
        // A schema entering or leaving the mask may now resolve to a different ancestor.
        for (lane, (&old, next)) in old_mask.iter().zip(overridden_schemas).enumerate() {
            let changed = old ^ next;
            diff.paint |= changed != 0;
            diff.layout[lane] |= changed;
            diff.metrics[lane] |= changed;
        }
        let _ = self.theme_scopes.scopes.switch_context(scope, next);
        self.theme_scopes
            .scopes
            .set_overridden_schemas(scope, overridden_schemas);
        if old_contrast != contrast
            || old_mask != overridden_schemas && !self.theme_scopes.contrast_sources.is_empty()
        {
            if contrast == [0; 4] {
                self.theme_scopes.contrast_sources.remove(&scope);
            } else {
                self.theme_scopes.contrast_sources.insert(scope, contrast);
            }
            let theme = &mut self.theme_scopes;
            for &id in theme.hosts.keys() {
                let enabled = theme.resolve_contrast(id);
                if theme
                    .scopes
                    .get(id)
                    .is_some_and(|entry| entry.is_high_contrast() != enabled)
                {
                    theme.scopes.set_high_contrast(id, enabled);
                    diff = ThemeScopeDiff::CONTRAST;
                }
            }
            // One pass over subscribers even if many nested scopes changed.
            if diff == ThemeScopeDiff::CONTRAST {
                for (node, (scope, cached)) in &mut theme.contrast_readers {
                    let enabled = scope
                        .and_then(|id| theme.scopes.get(id))
                        .is_some_and(ThemeScopeEntry::is_high_contrast);
                    if *cached != enabled {
                        *cached = enabled;
                        self.links[node].note(Caps::STATE);
                        self.pseudo_dirty.insert(node);
                    }
                }
            }
        }
        self.note_theme_scope_changed(scope);
        self.invalidate_global_paint();
        if diff.paint {
            self.dirty_visuals = true;
            self.layout.dirty_all_surfaces();
        }
        if diff.has_geometry() && !self.theme_scopes.geometry_spines.0.is_empty() {
            if diff.metrics != [0; 4] {
                let readers = std::mem::take(&mut self.theme_scopes.metric_readers);
                for (&bound, nodes) in &readers {
                    let mask = self.applicable_theme_diff(scope, bound, diff).metrics;
                    if mask == [0; 4] {
                        continue;
                    }
                    self.track_observation(|stats| stats.typography_visits += nodes.len());
                    for (&id, schemas) in nodes {
                        if schemas.iter().zip(mask).any(|(a, b)| a & b != 0)
                            && !self.is_exiting_snapshot(id)
                        {
                            self.invalidate_text_geometry(id);
                        }
                    }
                }
                self.theme_scopes.metric_readers = readers;
            }
            if diff.layout != [0; 4] && !self.theme_scopes.layout.is_empty() {
                let mut anchors = std::mem::take(&mut self.theme_scopes.revisits);
                anchors.extend(
                    self.theme_scopes
                        .anchors
                        .iter()
                        .map(|(root, &scope)| (root, scope)),
                );
                for (root, bound) in anchors.drain(..) {
                    let applicable = self.applicable_theme_diff(scope, bound, diff);
                    if applicable.layout == [0; 4] {
                        continue;
                    }
                    self.walk_theme_subtree(root, |tree, id| {
                        if id != root && tree.theme_scopes.anchors.contains_key(id)
                            || !tree.theme_scopes.geometry_spines.contains(id)
                            || tree.is_exiting_snapshot(id)
                        {
                            return false;
                        }
                        tree.refresh_theme_geometry(id, Some(applicable));
                        true
                    });
                }
                self.theme_scopes.revisits = anchors;
            }
        }
        true
    }

    fn applicable_theme_diff(
        &self,
        scope: ThemeScopeId,
        mut bound: ThemeScopeId,
        mut diff: ThemeScopeDiff,
    ) -> ThemeScopeDiff {
        while bound != scope {
            let Some(entry) = self.theme_scopes.scopes.get(bound) else {
                return ThemeScopeDiff::default();
            };
            diff.exclude_schemas(entry.schema_mask());
            let Some(parent) = entry.parent else {
                return ThemeScopeDiff::default();
            };
            bound = parent;
        }
        diff
    }

    fn invalidate_text_geometry(&mut self, id: NodeId) {
        if self.links[id].capabilities().contains(Caps::LAID_OUT) {
            self.band_geometry_changed(id);
        }
        if let Some(edit) = self.text_edits.get_mut(id) {
            edit.invalidate_geometry();
        }
        self.mark_dirty(
            id,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
    }

    fn refresh_theme_geometry(&mut self, id: NodeId, diff: Option<ThemeScopeDiff>) {
        if let Some(row) = self.theme_scopes.layout.get(id).copied() {
            for (property, entry) in ThemeLayoutProperty::ALL.into_iter().zip(row) {
                if let Some((token, fallback)) =
                    entry.filter(|(token, _)| diff.is_none_or(|diff| token.0.is_in(diff.layout)))
                {
                    self.project_layout_token(id, property, token, fallback);
                }
            }
        }
        if diff.is_none() && self.kinds.text_content(id).is_some() {
            self.invalidate_text_geometry(id);
        }
    }

    fn walk_theme_subtree(
        &mut self,
        root: NodeId,
        mut enter: impl FnMut(&mut Self, NodeId) -> bool,
    ) {
        if !enter(self, root) {
            return;
        }
        let mut stack = std::mem::take(&mut self.theme_scopes.walk);
        stack.push((root, 0));
        while let Some((node, child)) = stack.last_mut() {
            let physical = self.children(*node);
            let projected = self
                .theme_scopes
                .lexical_children
                .get(*node)
                .map_or(&[][..], |children| children.as_slice());
            let id = if let Some(&id) = physical.get(*child) {
                (!self.theme_scopes.lexical_parents.contains_key(id)).then_some(id)
            } else {
                projected.get(*child - physical.len()).copied()
            };
            if *child == physical.len() + projected.len() {
                stack.pop();
            } else {
                *child += 1;
                if let Some(id) = id.filter(|&id| id != root)
                    && enter(self, id)
                {
                    stack.push((id, 0));
                }
            }
        }
        self.theme_scopes.walk = stack;
    }

    fn walk_rendered_typography_subtree(
        &mut self,
        root: NodeId,
        mut enter: impl FnMut(&mut Self, NodeId) -> bool,
    ) {
        if !enter(self, root) {
            return;
        }
        let mut stack = std::mem::take(&mut self.theme_scopes.walk);
        stack.push((root, 0));
        while let Some((node, child)) = stack.last_mut() {
            let physical = self.children(*node);
            if let Some(&id) = physical.get(*child) {
                *child += 1;
                if id != root && enter(self, id) {
                    stack.push((id, 0));
                }
            } else {
                stack.pop();
            }
        }
        self.theme_scopes.walk = stack;
    }

    pub(super) fn refresh_typography_subtree_if_used(&mut self, root: NodeId) {
        let theme = &self.theme_scopes;
        if theme.anchors.is_empty() && theme.typography.is_empty() && theme.render_modes.is_empty()
        {
            return;
        }
        self.refresh_typography_subtree(root, true);
    }

    fn is_theme_host(&self, id: NodeId) -> bool {
        !self.theme_scopes.anchors.is_empty()
            && self
                .theme_scopes
                .anchors
                .get(id)
                .is_some_and(|scope| self.theme_scopes.hosts.get(scope) == Some(&id))
    }

    fn refresh_typography_change(&mut self, root: NodeId, geometry: bool) {
        if self.is_theme_host(root) {
            self.refresh_theme_subtree(root, geometry);
        } else if self.children(root).is_empty() && !self.theme_scopes.has_lexical_children(root) {
            if self.is_exiting_snapshot(root) {
                return;
            }
            self.refresh_typography_node(root, geometry);
            if geometry {
                self.refresh_theme_geometry(root, None);
                if self.kinds.text_content(root).is_none() {
                    self.invalidate_with_ink_hint(
                        root,
                        DirtyFlags::PAINT,
                        crate::observe::InvalidationCause::Property,
                        true,
                    );
                }
            } else {
                self.invalidate_with_ink_hint(
                    root,
                    DirtyFlags::PAINT,
                    crate::observe::InvalidationCause::Property,
                    true,
                );
            }
        } else {
            self.refresh_typography_subtree(root, geometry);
        }
    }

    fn refresh_typography_subtree(&mut self, root: NodeId, geometry: bool) {
        let has_render_modes = !self.theme_scopes.render_modes.is_empty();
        self.walk_rendered_typography_subtree(root, |tree, id| {
            if tree.is_exiting_snapshot(id) {
                return false;
            }
            tree.refresh_typography_node(id, geometry);
            if geometry {
                tree.refresh_theme_geometry(id, None);
            }
            if has_render_modes && tree.text_content(id).is_some() {
                tree.mark_subtree_paint(id);
            }
            true
        });
        self.dirty_visuals = true;
        self.layout.dirty_all_surfaces();
        if !self.theme_scopes.lexical_parents.is_empty() {
            self.invalidate_global_paint();
        } else {
            self.invalidate_paint_content();
        }
    }

    pub(super) fn refresh_theme_subtree_if_used(&mut self, root: NodeId) {
        let theme = &self.theme_scopes;
        if theme.anchors.is_empty()
            && theme.typography.is_empty()
            && theme.layout.is_empty()
            && theme.render_modes.is_empty()
            && self.text_decoration_overrides.is_empty()
        {
            return;
        }
        // Physical moves can precede the authored reparent during reconciliation.
        if !theme.lexical_parents.is_empty()
            && theme
                .lexical_parent(root, &self.links)
                .is_some_and(|parent| {
                    theme
                        .lexical_ancestry(parent, &self.links)
                        .any(|id| id == root)
                })
        {
            return;
        }
        self.refresh_theme_subtree(root, true);
    }

    fn refresh_theme_subtree(&mut self, root: NodeId, geometry: bool) {
        if self.theme_scopes.geometry_spines.contains(root)
            && let Some(parent) = self.theme_scopes.lexical_parent(root, &self.links)
        {
            self.mark_theme_geometry_spine(parent);
        }
        let has_text_decorations = !self.text_decoration_overrides.is_empty();
        let has_render_modes = !self.theme_scopes.render_modes.is_empty();
        self.walk_theme_subtree(root, |tree, id| {
            if tree.is_exiting_snapshot(id) {
                return false;
            }
            tree.refresh_typography_node(id, geometry);
            if geometry {
                tree.refresh_theme_geometry(id, None);
            }
            if (has_text_decorations || has_render_modes) && tree.text_content(id).is_some() {
                if has_text_decorations {
                    tree.band_geometry_changed(id);
                }
                tree.mark_subtree_paint(id);
            }
            true
        });
        if !self.theme_scopes.lexical_parents.is_empty()
            && (!self.theme_scopes.typography.is_empty()
                || !self.theme_scopes.hosts.is_empty()
                || has_text_decorations
                || has_render_modes)
        {
            // Only the outermost physical projection edges under this root
            // can lead to descendants missed by the lexical walk.
            let mut roots = std::mem::take(&mut self.theme_scopes.projected_roots);
            for (id, _) in &self.theme_scopes.lexical_parents {
                let mut parent = self.parent(id);
                while let Some(node) = parent {
                    if node == root {
                        roots.push(id);
                        break;
                    }
                    if self.theme_scopes.lexical_parents.contains_key(node) {
                        break;
                    }
                    parent = self.parent(node);
                }
            }
            for projected in roots.drain(..) {
                self.walk_rendered_typography_subtree(projected, |tree, id| {
                    if tree.is_exiting_snapshot(id) {
                        return false;
                    }
                    tree.refresh_typography_node(id, geometry);
                    if geometry {
                        tree.refresh_theme_geometry(id, None);
                    }
                    if (has_text_decorations || has_render_modes) && tree.text_content(id).is_some()
                    {
                        if has_text_decorations {
                            tree.band_geometry_changed(id);
                        }
                        tree.mark_subtree_paint(id);
                    }
                    true
                });
            }
            self.theme_scopes.projected_roots = roots;
        }
        self.dirty_visuals = true;
        self.layout.dirty_all_surfaces();
        if !self.theme_scopes.lexical_parents.is_empty() {
            self.invalidate_global_paint();
        } else {
            self.invalidate_paint_content();
        }
    }

    pub(super) fn refresh_typography_node(&mut self, id: NodeId, geometry: bool) {
        if geometry && !self.theme_scopes.metric_scopes.is_empty() {
            self.theme_scopes.forget_metric_reader(id);
        }
        if self.theme_scopes.typography.is_empty()
            && self.theme_scopes.hosts.is_empty()
            && self.theme_scopes.contrast_readers.is_empty()
        {
            return;
        }
        let rendered_parent = self.theme_scopes.rendered_parent(id, &self.links);
        let is_portal = self.theme_scopes.is_portal_root(id);
        let inherited = rendered_parent.map_or_else(NodeTypographySlots::default, |parent| {
            self.theme_scopes.inherited(parent, &self.links)
        });
        let anchor = (!self.theme_scopes.anchors.is_empty())
            .then(|| self.theme_scopes.anchors.get(id).copied())
            .flatten();
        let host = anchor.filter(|scope| self.theme_scopes.hosts.get(scope) == Some(&id));
        let has_contrast_reader = !self.theme_scopes.contrast_readers.is_empty()
            && self.theme_scopes.contrast_readers.contains_key(id);
        let parent_scope = if host.is_some() || has_contrast_reader {
            self.theme_scopes
                .lexical_parent(id, &self.links)
                .and_then(|parent| self.node_theme_scope(parent))
        } else {
            None
        };
        let theme = &mut self.theme_scopes;
        if let Some(host) = host {
            if let Some(previous) = theme.scopes.get(host).map(|scope| scope.parent)
                && previous != parent_scope
                && theme.scopes.set_parent(host, parent_scope)
                && let Some(previous) = previous
            {
                theme.release_scope(previous);
            }
            // An ancestor may have moved even when this host kept its direct parent.
            let contrast = theme.resolve_contrast(host);
            theme.scopes.set_high_contrast(host, contrast);
        }
        let mut contrast_geometry_changed = false;
        if has_contrast_reader && let Some((bound, cached)) = theme.contrast_readers.get_mut(id) {
            *bound = anchor.or(parent_scope);
            let enabled = bound
                .and_then(|scope| theme.scopes.get(scope))
                .is_some_and(ThemeScopeEntry::is_high_contrast);
            if *cached != enabled {
                *cached = enabled;
                self.links[id].note(Caps::STATE);
                self.pseudo_dirty.insert(id);
                contrast_geometry_changed = theme.geometry_spines.contains(id);
            }
        }
        let mut effective = if is_portal {
            if host.is_some() {
                theme.enclosing_theme_baseline(id, parent_scope, &self.links)
            } else {
                theme.theme_baseline_for(id, &self.links)
            }
        } else if theme.typography.get(id).is_some_and(|entry| entry.reset) && host.is_none() {
            theme.theme_baseline_for(id, &self.links)
        } else {
            inherited
        };
        if let Some(entry) = theme.typography.get_mut(id) {
            let overrides = theme.metrics.present(entry.own.metrics_id);
            if let Some(own) = theme.metrics.get(entry.own.metrics_id).copied() {
                let metrics = own.inherit(
                    theme
                        .metrics
                        .get(effective.metrics_id)
                        .copied()
                        .unwrap_or_default(),
                    overrides,
                );
                let present = theme.metrics.present(effective.metrics_id) | overrides;
                if let Some(metrics_id) = theme.metrics.intern_masked(metrics, present) {
                    effective.metrics_id = metrics_id;
                }
                if overrides.contains(Flags::OVERRIDE_COLOR) {
                    effective.color_ink = entry.own.color_ink;
                }
            }
            entry.effective = effective;
        }
        if let Some(host) = host {
            theme.scopes.set_baseline(host, effective);
        }
        if geometry
            && let Some(metrics) = theme.metrics.get(effective.metrics_id).copied()
            && metrics.depends_on([u64::MAX; 4])
        {
            if self.kinds.text_content(id).is_some() {
                self.links[id].note(Caps::THEME);
                theme.index_metric_reader(id, metrics, &self.links);
            }
            self.mark_theme_geometry_spine(id);
        }
        if contrast_geometry_changed {
            self.mark_dirty(id, DirtyFlags::LAYOUT);
        }
    }

    pub(super) fn remove_node_typography_only(&mut self, id: NodeId) {
        if !self.theme_scopes.typography.is_empty()
            && let Some(entry) = self.theme_scopes.typography.remove(id)
            && entry.own.color_ink != InkSlotId::default()
        {
            self.release_projected_foreground(id, entry.own.color_ink);
        }
    }

    pub(super) fn remove_node_theme(&mut self, id: NodeId) {
        let projections = if !self.theme_scopes.lexical_children.is_empty() {
            self.theme_scopes
                .lexical_children
                .remove(id)
                .unwrap_or_default()
        } else {
            SmallVec::new()
        };
        if !self.theme_scopes.typography.is_empty()
            && let Some(entry) = self.theme_scopes.typography.remove(id)
            && entry.own.color_ink != InkSlotId::default()
        {
            self.release_projected_foreground(id, entry.own.color_ink);
        }
        let theme = &mut self.theme_scopes;
        if !theme.lexical_parents.is_empty() {
            theme.remove_lexical_parent(id);
        }
        if !theme.portal_roots.is_empty() {
            theme.portal_roots.remove(&id);
        }
        for &node in &projections {
            theme.lexical_parents.remove(node);
        }
        if !theme.metric_scopes.is_empty() {
            theme.forget_metric_reader(id);
        }
        if !theme.render_modes.is_empty() {
            theme.render_modes.remove(id);
        }
        if !theme.layout.is_empty() {
            theme.layout.remove(id);
        }
        if !theme.frozen.is_empty() {
            theme.frozen.remove(id);
        }
        if !theme.geometry_spines.0.is_empty() {
            theme.geometry_spines.remove(id);
        }
        if !theme.contrast_readers.is_empty() {
            theme.contrast_readers.remove(id);
        }
        if !theme.anchors.is_empty() {
            theme.remove_anchor(id);
        }
        for node in projections {
            if !self.is_exiting_snapshot(node) && !self.is_lexically_within(node, id) {
                self.refresh_theme_subtree_if_used(node);
            }
        }
    }

    pub(crate) fn frozen_text_optical_control(&self, id: NodeId) -> Option<bool> {
        self.theme_scopes
            .frozen
            .get(id)
            .and_then(|frozen| frozen.optical_control)
    }

    pub(crate) fn frozen_text_vertical_align(&self, id: NodeId) -> Option<TextVerticalAlign> {
        self.theme_scopes
            .frozen
            .get(id)
            .and_then(|frozen| frozen.vertical_align)
    }

    pub(super) fn freeze_typography_for_exit(&mut self, id: NodeId) {
        if self.theme_scopes.frozen.contains_key(id) {
            return;
        }
        let slots = self.theme_scopes.inherited(id, &self.links);
        let present = self.theme_scopes.metrics.present(slots.metrics_id);
        let effects = self.resolve_leaf_text_effects(id);
        let is_text = self
            .kind(id)
            .and_then(crate::NodeKind::text_content)
            .is_some();
        if present.is_empty() && effects.is_empty() && !is_text {
            return;
        }
        let optical_control = is_text.then(|| self.display_presentation(id).optical_control);
        let vertical_align = is_text.then(|| self.text_vertical_align(id));
        let decoration = is_text.then(|| {
            let base = crate::text::TextStyle::defaulted(self.text_style(id)).decoration;
            self.resolve_node_text_decoration(id, base)
        });
        let render_mode = is_text.then(|| self.resolve_node_text_render_mode(id));
        let metrics = self
            .theme_scopes
            .metrics
            .get(slots.metrics_id)
            .copied()
            .unwrap_or_default();
        macro_rules! freeze {
            ($(($field:ident, $flag:ident)),+ $(,)?) => {[$(match metrics.$field {
                MetricField::Token(schema, slot) => {
                    let scope = self
                        .theme_scopes
                        .typography_token_scope(id, Flags::$flag, &self.links);
                    self.theme_scopes.token(scope, (schema, slot))
                }
                MetricField::Literal(_) => None,
            }),+]};
        }
        let tokens = freeze!(
            (font_family, OVERRIDE_FONT_FAMILY),
            (font_size, OVERRIDE_FONT_SIZE),
            (font_weight, OVERRIDE_FONT_WEIGHT),
            (line_height, OVERRIDE_LINE_HEIGHT),
            (text_align, OVERRIDE_TEXT_ALIGN),
            (font_style, OVERRIDE_FONT_STYLE),
            (font_numeric, OVERRIDE_FONT_NUMERIC),
            (letter_spacing, OVERRIDE_LETTER_SPACING),
            (lang, OVERRIDE_LANG),
            (overflow_wrap, OVERRIDE_OVERFLOW_WRAP)
        );
        let viewport = self.layout_view(id);
        let foreground = present
            .contains(Flags::OVERRIDE_COLOR)
            .then(|| self.node_foreground(id));
        self.note(id, Caps::THEME);
        self.theme_scopes.frozen.insert(
            id,
            FrozenTypography {
                slots,
                viewport,
                tokens,
                foreground,
                effects,
                decoration,
                render_mode,
                optical_control,
                vertical_align,
            },
        );
    }

    pub(super) fn thaw_typography_for_exit(&mut self, id: NodeId) {
        if let Some(frozen) = self.theme_scopes.frozen.remove(id)
            && (frozen
                .optical_control
                .is_some_and(|was| was != self.display_presentation(id).optical_control)
                || frozen
                    .vertical_align
                    .is_some_and(|was| was != self.text_vertical_align(id)))
        {
            self.mark_dirty(id, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
    }
}
