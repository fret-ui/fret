//! Projection of checked VM values into core text, ink, and texture payloads.

use std::sync::Arc;

use fret_core::{
    NodeId, NodeKind, NodeStyle, UiTree,
    text::{FontStyle, FontWeight, RichInlineCatalog, RichText, RichToken, TextSpan},
};
use fret_loader::schema::{FontNumericKeyword, FontStyleKeyword, rich_span_fields};
use fret_render::{
    BoxShadow, GradientColorSpace, GradientView, Icon, IconMaskIdentity, IconPath, IconStyle, Rect,
    StrokeLineCap, StrokeLineJoin, StrokeScaleMode,
};
use smallvec::SmallVec;

use super::{
    BundleError, FretBundle, MountedBundle, owner_error, style::PixelUnits, tree_error, vm,
};

impl MountedBundle {
    pub(crate) fn discard_staged_text_hashes(&mut self) {
        self.scratch.staged_text_hashes.clear();
    }

    pub(crate) fn commit_staged_text_hashes(&mut self, tree: &UiTree) {
        let image = &mut self.bundle;
        for (id, hash) in self.scratch.staged_text_hashes.drain(..) {
            let Some(index) = image.lifecycle.control_changes.node_index(id) else {
                continue;
            };
            let Some(edit) = tree.text_edit(id) else {
                continue;
            };
            if edit.config().is_none() || text_content_hash(edit.draft()) == hash {
                image.nodes[index].projected_text_hash = Some(hash);
            }
        }
    }

    /// Applies a host-provided structured `@rich-text` value to a live node of this mount.
    /// Each box is `[index, width, height]` with an optional numeric baseline and alignment
    /// keyword. Use `null` for the default baseline when providing only the alignment.
    /// The binding names follow box order and supply visuals from the catalog. An empty slice
    /// supplies no visuals, and individual empty entries leave those slots unpainted.
    /// Returns false for an invalid value, an unknown binding, or a non-live node.
    ///
    /// # Errors
    ///
    /// Returns a mount error for a different tree or if the tree rejects the update.
    pub fn set_structured_rich_text(
        &self,
        tree: &mut UiTree,
        node: NodeId,
        value: &crate::UiValue,
        catalog: &RichInlineCatalog,
        bindings: &[Option<&str>],
    ) -> Result<bool, BundleError> {
        if tree.id() != self.host.tree {
            return Err(owner_error());
        }
        if !self.is_live_node(node) {
            return Ok(false);
        }
        let Some((rich, alt, paints)) =
            crate::patch::rich_text::read_with_paints(value, catalog, bindings)
        else {
            return Ok(false);
        };
        tree.set_rich_inline_text(node, rich, alt, paints)
            .map_err(tree_error)?;
        Ok(true)
    }
}

#[derive(Default)]
pub(super) struct InlineIcon {
    pub(super) path: Option<InlinePath>,
    path_authored: bool,
    pub(super) asset: Option<Icon>,
    pub(super) name: Option<smol_str::SmolStr>,
    pub(super) overrides: IconOverrides,
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct IconOverrides {
    pub(super) view_box: Option<Rect>,
    pub(super) stroke_width: Option<f32>,
    pub(super) even_odd: Option<bool>,
    pub(super) cap: Option<StrokeLineCap>,
    pub(super) join: Option<StrokeLineJoin>,
}

impl IconOverrides {
    // A multi-path SVG can mix filled and stroked paths. Resolve authored overrides
    // per path, marking authored stroke-width overrides as NonScaling logical pixels.
    fn paint(
        self,
        path: &IconPath,
        has_strokes: bool,
    ) -> (IconStyle, StrokeLineCap, StrokeLineJoin, StrokeScaleMode) {
        let authored_stroke = self.stroke_width.filter(|w| w.is_finite() && *w >= 0.);
        let (width, scale_mode) = match authored_stroke {
            Some(_) if has_strokes && !matches!(path.style(), IconStyle::Stroke { .. }) => {
                (0., StrokeScaleMode::ViewBox)
            }
            Some(width) => (width, StrokeScaleMode::NonScaling),
            None => match path.style() {
                IconStyle::Stroke { width } => (width, path.stroke_scale_mode()),
                _ => (0., StrokeScaleMode::ViewBox),
            },
        };
        if width > 0. {
            (
                IconStyle::Stroke { width },
                self.cap.unwrap_or(path.line_cap()),
                self.join.unwrap_or(path.line_join()),
                scale_mode,
            )
        } else {
            let even_odd = self
                .even_odd
                .unwrap_or(path.style() == IconStyle::EvenOddFill);
            (
                if even_odd {
                    IconStyle::EvenOddFill
                } else {
                    IconStyle::Fill
                },
                path.line_cap(),
                path.line_join(),
                StrokeScaleMode::ViewBox,
            )
        }
    }

    fn matches(self, source: &Icon, current: &Icon) -> bool {
        if self == Self::default() {
            return super::resources::same_icon(source, current);
        }
        let has_strokes = source
            .paths()
            .iter()
            .any(|p| matches!(p.style(), IconStyle::Stroke { .. }));
        self.view_box.unwrap_or(source.view_box()) == current.view_box()
            && source.is_mirrored_horizontal() == current.is_mirrored_horizontal()
            && source.paths().len() == current.paths().len()
            && source
                .paths()
                .iter()
                .zip(current.paths())
                .all(|(path, existing)| {
                    path.data() == existing.data()
                        && self.paint(path, has_strokes)
                            == (
                                existing.style(),
                                existing.line_cap(),
                                existing.line_join(),
                                existing.stroke_scale_mode(),
                            )
                })
    }

    fn resolve(self, source: &Icon, previous: Option<IconMaskIdentity>) -> Icon {
        if self.matches(source, source) {
            return source.clone();
        }
        let mut paths = source.paths().to_vec();
        let has_strokes = paths
            .iter()
            .any(|p| matches!(p.style(), IconStyle::Stroke { .. }));
        for path in &mut paths {
            let (style, cap, join, scale_mode) = self.paint(path, has_strokes);
            path.set_paint(style, cap, join);
            path.set_stroke_scale_mode(scale_mode);
        }
        let icon = Icon::new_with_mask_identity(
            paths,
            self.view_box.unwrap_or(source.view_box()),
            previous,
        );
        if source.is_mirrored_horizontal() {
            icon.mirrored_horizontal()
        } else {
            icon
        }
    }

    pub(super) fn publish(
        self,
        tree: &mut UiTree,
        id: NodeId,
        source: Option<&Icon>,
    ) -> Result<bool, BundleError> {
        let current = match tree.kind(id) {
            Some(NodeKind::Icon(icon)) => Some(icon),
            _ => None,
        };
        let icon = if let Some(source) = source {
            if current.is_some_and(|existing| self.matches(source, existing)) {
                return Ok(false);
            }
            self.resolve(source, current.map(Icon::mask_identity))
        } else {
            if current.is_some_and(|existing| existing.paths().is_empty()) {
                return Ok(false);
            }
            Icon::new([])
        };
        tree.node_mut(id)
            .map_err(tree_error)?
            .set_kind(NodeKind::Icon(icon))
            .map_err(tree_error)?;
        Ok(true)
    }
}

pub(super) enum InlinePath {
    Current,
    Updated(String),
}

impl InlineIcon {
    pub(super) fn has_icon(&self) -> bool {
        self.path_authored || self.name.is_some() || self.asset.is_some()
    }

    pub(super) fn read_path(&mut self, path: Option<&str>, current: Option<&NodeKind>) {
        self.name = None;
        self.path_authored = true;
        self.path = path.filter(|path| !path.is_empty()).map(|path| {
            if Self::current(current).is_some_and(|(_, previous)| previous.data() == path) {
                InlinePath::Current
            } else {
                InlinePath::Updated(path.to_owned())
            }
        });
    }

    fn current(kind: Option<&NodeKind>) -> Option<(&Icon, &IconPath)> {
        let NodeKind::Icon(icon) = kind? else {
            return None;
        };
        let [path] = icon.paths() else {
            return None;
        };
        Some((icon, path))
    }

    pub(super) fn publish(self, tree: &mut UiTree, id: NodeId) -> Result<(), BundleError> {
        let Some(path) = self.path else {
            return self
                .overrides
                .publish(tree, id, self.asset.as_ref())
                .map(|_| ());
        };
        let stroke = self
            .overrides
            .stroke_width
            .filter(|width| width.is_finite() && *width > 0.0);
        let (style, cap, join, scale_mode) = if let Some(width) = stroke {
            (
                IconStyle::Stroke { width },
                self.overrides.cap.unwrap_or_default(),
                self.overrides.join.unwrap_or_default(),
                StrokeScaleMode::NonScaling,
            )
        } else {
            let style = if self.overrides.even_odd.unwrap_or(false) {
                IconStyle::EvenOddFill
            } else {
                IconStyle::Fill
            };
            (
                style,
                StrokeLineCap::default(),
                StrokeLineJoin::default(),
                StrokeScaleMode::ViewBox,
            )
        };
        let view_box = self.overrides.view_box.unwrap_or(Icon::DEFAULT_VIEW_BOX);
        let data = match path {
            InlinePath::Current => {
                let Some((icon, path)) = Self::current(tree.kind(id)) else {
                    return Ok(());
                };
                if (
                    path.style(),
                    path.line_cap(),
                    path.line_join(),
                    path.stroke_scale_mode(),
                ) == (style, cap, join, scale_mode)
                    && !icon.is_mirrored_horizontal()
                    && icon.view_box() == view_box
                {
                    return Ok(());
                }
                path.data().to_owned()
            }
            InlinePath::Updated(data) => data,
        };
        let icon = Icon::new([IconPath::new(data, style)
            .with_stroke_style(cap, join)
            .with_stroke_scale_mode(scale_mode)])
        .with_view_box(view_box);
        tree.node_mut(id)
            .map_err(tree_error)?
            .set_kind(NodeKind::Icon(icon))
            .map_err(tree_error)
    }
}

pub(super) fn box_shadows(
    value: vm::ValueRef<'_>,
    units: PixelUnits,
    limit_dp: Option<f32>,
) -> SmallVec<[BoxShadow; 4]> {
    // Mod lists carry the admission peak alongside the list. Always charge
    // the decoded layers themselves, independently of the declared peak.
    let value = if limit_dp.is_some() && !value.is_list_or_tuple() && value.len() == Some(2) {
        value.field(1).unwrap_or(value)
    } else {
        value
    };
    let mut shadows = SmallVec::new();
    if value.is_list_or_tuple() {
        for index in 0..value.len().unwrap_or_default().min(shadows.inline_size()) {
            if let Some(layer) = value.field(index)
                && let Some(shadow) = box_shadow(layer, units, limit_dp)
            {
                shadows.push(shadow);
            }
        }
    } else if let Some(shadow) = box_shadow(value, units, limit_dp) {
        shadows.push(shadow);
    }
    shadows
}

fn box_shadow(
    value: vm::ValueRef<'_>,
    units: PixelUnits,
    limit_dp: Option<f32>,
) -> Option<BoxShadow> {
    // The compiler lowers shadow records to six fields in lexical name order.
    let pixels = |slot| {
        units
            .with_basis(fret_core::layout::PercentBasis::shadow(slot))
            .value_pixels(value.field(slot)?)
    };
    let mut shadow = BoxShadow::new(
        [pixels(3)?, pixels(4)?],
        pixels(0)?.max(0.0),
        pixels(5)?,
        value.field(1)?.as_color()?,
        value.field(2)?.as_bool()?,
    );
    if let Some(limit_dp) = limit_dp {
        let density = units.density.surface_dp;
        let extent = 32.0 * density;
        *shadow.blur_mut() = shadow.blur().min(limit_dp.min(64.0) * density);
        *shadow.offset_mut() = shadow.offset().map(|px| px.clamp(-extent, extent));
        *shadow.spread_mut() = shadow.spread().clamp(-extent, extent);
    }
    Some(shadow.sanitized())
}

pub(super) fn clip_path(
    value: vm::ValueRef<'_>,
    density: vm::UnitScale,
) -> Option<fret_core::ClipPath> {
    use fret_core::layout::Length;

    let mut points = [[Length::Auto; 2]; fret_render::MAX_CLIP_POLYGON_VERTICES];
    let points = points.get_mut(..value.len()?)?;
    for (index, point) in points.iter_mut().enumerate() {
        let pair = value.field(index)?;
        for (axis, coordinate) in point.iter_mut().enumerate() {
            *coordinate = pair.field(axis)?.as_length()?.to_core(density)?;
        }
    }
    fret_core::ClipPath::polygon(points)
}

pub(super) fn text_content_hash(text: &str) -> u64 {
    #[cfg(test)]
    super::identity::TEXT_HASHES.update(|n| n + 1);
    fret_loader::blake3_64(text.as_bytes())
}

pub(super) fn set_display_text(
    tree: &mut UiTree,
    retained: &super::Retained,
    bundle: &FretBundle,
    text: vm::Text<'_>,
    previous_hash: Option<u64>,
    projected_hash: &mut Option<u64>,
) -> Result<(), BundleError> {
    let node = retained.node;
    let is_rich = matches!(tree.kind(node), Some(NodeKind::RichText(_)));
    if let Some(resolved) = text.resolve(tree, bundle.text_bytes()) {
        if retained.is_display_site() && !is_rich {
            // The public leaf already owns the last published bytes. Do not
            // carry a stale hash across a relink or allocate scratch for a hit.
            *projected_hash = None;
            if tree
                .text_content(node)
                .is_some_and(|old| old.as_str() == resolved)
            {
                return Ok(());
            }
        } else {
            let hash = text_content_hash(resolved);
            *projected_hash = Some(hash);
            if !is_rich && previous_hash == Some(hash) {
                return Ok(());
            }
        }
    }
    if is_rich {
        tree.node_mut(node)
            .map_err(tree_error)?
            .set_kind(NodeKind::Text(Default::default()))
            .map_err(tree_error)?;
    }
    let reference = match text {
        vm::Text::Ref(text) | vm::Text::InlineRef { text, .. } => text,
        vm::Text::Borrowed(text) | vm::Text::InlineBorrowed { text, .. } => {
            tree.push_scratch_str(text).ok_or(super::QUOTA)?
        }
        vm::Text::Shared(text) | vm::Text::InlineShared { text, .. } => {
            tree.push_scratch_str(text).ok_or(super::QUOTA)?
        }
    };
    tree.set_node_text_from_str_ref(node, bundle.text_bytes(), reference);
    Ok(())
}

pub(super) fn set_text(
    tree: &mut UiTree,
    retained: &super::Retained,
    bundle: &FretBundle,
    value: vm::ValueRef<'_>,
    (is_editor, origin): (bool, Option<fret_core::TextValueOrigin>),
    (previous_hash, projected_hash, staged_hash): (Option<u64>, &mut Option<u64>, &mut Option<u64>),
    units: PixelUnits,
) -> Result<(), BundleError> {
    let node = retained.node;
    if let Some(text) = value.as_text() {
        if is_editor || tree.text_edit(node).is_some() {
            if let Some(resolved) = text.resolve(tree, bundle.text_bytes()) {
                // Versioned editors must see independent writes even when their bytes
                // equal a previous projection. Unbound display leaves retain hash caching.
                let hash = if origin.is_none() {
                    let (hash, changed) =
                        secret_editor_text_changed(tree, node, resolved, previous_hash);
                    if !changed {
                        *projected_hash = Some(hash);
                        return Ok(());
                    }
                    Some(hash)
                } else {
                    None
                };
                let apply = |tree: &mut UiTree, text: &str| match origin {
                    Some(origin) => Ok(tree.apply_bound_editor_text(node, text, origin)),
                    None => set_secret_editor_text(tree, node, text),
                };
                let accepted = match text {
                    vm::Text::Shared(s) | vm::Text::InlineShared { text: s, .. } => apply(tree, s)?,
                    vm::Text::Borrowed(s) | vm::Text::InlineBorrowed { text: s, .. } => {
                        apply(tree, s)?
                    }
                    vm::Text::Ref(_) | vm::Text::InlineRef { .. } => {
                        let owned = zeroize::Zeroizing::new(resolved.to_owned());
                        apply(tree, &owned)?
                    }
                };
                if accepted {
                    *projected_hash = hash;
                } else if origin.is_none() {
                    *staged_hash = hash;
                }
            }
            return Ok(());
        }
        return set_display_text(tree, retained, bundle, text, previous_hash, projected_hash);
    }
    let single = value.as_span();
    let count = if single.is_some() {
        1
    } else if let Some(count) = value.span_count() {
        count
    } else {
        return Ok(());
    };
    let spans = || {
        single
            .map(Some)
            .into_iter()
            .chain(value.spans().take(if single.is_some() { 0 } else { count }))
    };
    #[inline(never)]
    fn matches_existing(
        tree: &UiTree,
        bundle: &FretBundle,
        current: &RichText,
        value: vm::ValueRef<'_>,
        single: Option<vm::RichSpan<'_>>,
        count: usize,
        units: PixelUnits,
    ) -> bool {
        let spans = single
            .map(Some)
            .into_iter()
            .chain(value.spans().take(if single.is_some() { 0 } else { count }));
        matches_rich(tree, bundle, current, spans, units)
    }
    #[inline(never)]
    fn has_any_inline(
        value: vm::ValueRef<'_>,
        single: Option<vm::RichSpan<'_>>,
        count: usize,
    ) -> bool {
        single
            .map(Some)
            .into_iter()
            .chain(value.spans().take(if single.is_some() { 0 } else { count }))
            .flatten()
            .any(|span| span.inline_size.is_some())
    }
    #[inline(never)]
    fn has_inline_slot(
        value: vm::ValueRef<'_>,
        single: Option<vm::RichSpan<'_>>,
        count: usize,
        slot: u64,
    ) -> bool {
        single
            .map(Some)
            .into_iter()
            .chain(value.spans().take(if single.is_some() { 0 } else { count }))
            .flatten()
            .any(|candidate| candidate.text.inline_slot() == Some(slot))
    }
    if let Some(NodeKind::RichText(current)) = tree.kind(node)
        && current.inline_boxes().is_empty()
        && current.spans().len() == count
        && matches_existing(tree, bundle, current, value, single, count, units)
    {
        return Ok(());
    }
    let has_inline = has_any_inline(value, single, count);
    let mut text = String::new();
    let mut alternate = has_inline.then(String::new);
    let mut slots = Vec::new();
    let mut styles = Vec::new();
    let mut inline_boxes: Vec<fret_core::text::InlineBox> = Vec::new();
    let mut next_fallback_slot = 0u64;
    let mut last_prompt_end = None;
    for span in spans() {
        let Some(span) = span else {
            return Ok(());
        };
        let Some(next) = span.text.resolve(tree, bundle.text_bytes()) else {
            return Ok(());
        };
        let alt_start = alternate.as_ref().map_or(0, String::len);
        if let Some(alt) = &mut alternate {
            alt.extend(
                next.chars()
                    .filter(|ch| !matches!(*ch, RichToken::PLACEHOLDER | RichToken::JOINER)),
            );
        }
        if let Some(size) = span.inline_size {
            let slot_id = if let Some(base) = span.text.inline_slot() {
                let mut candidate = base;
                let mut duplicate = 1u64;
                while inline_boxes.iter().any(|existing| existing.id == candidate) {
                    let mut bytes = [0u8; 16];
                    bytes[..8].copy_from_slice(&base.to_le_bytes());
                    bytes[8..].copy_from_slice(&duplicate.to_le_bytes());
                    candidate = fret_loader::blake3_64(&bytes) | (1u64 << 63);
                    duplicate = duplicate.saturating_add(1);
                }
                candidate
            } else {
                while inline_boxes
                    .iter()
                    .any(|existing| existing.id == next_fallback_slot)
                    || has_inline_slot(value, single, count, next_fallback_slot)
                {
                    next_fallback_slot = next_fallback_slot.saturating_add(1);
                }
                let assigned = next_fallback_slot;
                next_fallback_slot = next_fallback_slot.saturating_add(1);
                assigned
            };
            let Some(token) = RichToken::new(slot_id, size, next.into()) else {
                return Ok(());
            };
            if let Some(alt) = &alternate {
                slots.push((slot_id, alt_start..alt.len()));
            }
            if let Some(end) = last_prompt_end {
                let connector = &text[end..];
                if connector.is_empty() || matches!(connector.trim_matches(' '), "+" | "＋") {
                    let connector = smol_str::SmolStr::new(connector);
                    text.truncate(end);
                    for ch in connector.chars() {
                        text.push(RichToken::JOINER);
                        text.push(ch);
                    }
                    text.push(RichToken::JOINER);
                }
            }
            inline_boxes.push(token.inline_box(text.len()));
            text.push(RichToken::PLACEHOLDER);
            last_prompt_end = Some(text.len());
            continue;
        }
        let start = text.len();
        text.push_str(next);
        let styled = span.style.iter().any(Option::is_some);
        if styled {
            last_prompt_end = None;
        }
        if styled || !has_inline {
            styles.push(span_style(span, start..text.len(), tree, bundle, units));
        }
    }
    let alternate =
        alternate.and_then(|text| fret_core::text::RichInlineAlt::with_slots(text, slots));
    let current = match tree.kind(node) {
        Some(NodeKind::RichText(current)) => Some(current.as_ref()),
        _ => None,
    };
    // Keep host placement for stable slots across label and locale updates
    // while each slot retains its identity and logical dimensions.
    if let Some(current) = current {
        for new in &mut inline_boxes {
            if let Some(old) = current
                .inline_boxes()
                .iter()
                .find(|old| old.id == new.id && old.width == new.width && old.height == new.height)
            {
                new.baseline = old.baseline;
                new.vertical_align = old.vertical_align;
            }
        }
    }
    let rich = RichText::new(text.into())
        .with_spans(styles)
        .with_inline_boxes(inline_boxes);
    let different = current != Some(&rich);
    let mut target = tree.node_mut(node).map_err(tree_error)?;
    if different {
        target
            .set_kind(NodeKind::RichText(Arc::new(rich)))
            .map_err(tree_error)?;
    }
    target.set_rich_inline_alt(alternate).map_err(tree_error)?;
    Ok(())
}

pub(super) fn secret_editor_text_changed(
    tree: &UiTree,
    node: NodeId,
    text: &str,
    previous_hash: Option<u64>,
) -> (u64, bool) {
    let hash = text_content_hash(text);
    if previous_hash == Some(hash) {
        return (hash, false);
    }
    let current = tree
        .text_edit(node)
        .map(fret_core::text::TextEditState::draft)
        .or_else(|| tree.text_content(node).map(|content| content.as_str()));
    (hash, current != Some(text))
}

pub(super) fn set_secret_editor_text(
    tree: &mut UiTree,
    node: NodeId,
    text: &str,
) -> Result<bool, BundleError> {
    tree.set_secret_editor_text(node, text).map_err(tree_error)
}

fn matches_rich<'a>(
    tree: &UiTree,
    bundle: &FretBundle,
    current: &RichText,
    spans: impl Iterator<Item = Option<vm::RichSpan<'a>>>,
    units: PixelUnits,
) -> bool {
    let mut end = 0;
    for (old, span) in current.spans().iter().zip(spans) {
        let Some(span) = span else {
            return false;
        };
        let Some(text) = span.text.resolve(tree, bundle.text_bytes()) else {
            return false;
        };
        let range = end..end + text.len();
        if span.inline_size.is_some()
            || current.text().get(range.clone()) != Some(text)
            || *old != span_style(span, range.clone(), tree, bundle, units)
        {
            return false;
        }
        end = range.end;
    }
    end == current.text().len()
}

fn span_style(
    span: vm::RichSpan<'_>,
    range: std::ops::Range<usize>,
    tree: &UiTree,
    bundle: &FretBundle,
    units: PixelUnits,
) -> TextSpan {
    let mut style = TextSpan::new(range);
    use rich_span_fields as fields;
    for value in span
        .style
        .into_iter()
        .flatten()
        .filter(|value| value.len() == Some(fields::CANONICAL_LEN))
    {
        if let Some(color) = value.field(fields::COLOR).and_then(vm::ValueRef::as_color) {
            style = style.with_color(Some(color));
        }
        if let Some(family) = value
            .field(fields::FONT_FAMILY)
            .and_then(vm::ValueRef::as_text)
            .and_then(|text| text.resolve(tree, bundle.text_bytes()))
        {
            style = style.with_font_family(Some(family.into()));
        }
        if let Some(lang) = value
            .field(fields::LANG)
            .and_then(vm::ValueRef::as_text)
            .and_then(|text| text.resolve(tree, bundle.text_bytes()))
        {
            style = style.with_lang(Some(lang.into()));
        }
        if let Some(numeric) = value
            .field(fields::FONT_NUMERIC)
            .and_then(vm::ValueRef::as_u64)
            .and_then(FontNumericKeyword::from_hash)
        {
            let tabular = u16::from(numeric == FontNumericKeyword::Tabular);
            style = style.with_font_features(Some(
                [(*b"tnum", tabular), (*b"pnum", 1 - tabular)]
                    .into_iter()
                    .collect(),
            ));
        }
        if let Some(size) = value
            .field(fields::FONT_SIZE)
            .and_then(|field| units.for_font().value_pixels(field))
        {
            style = style.with_size(Some(size.max(1.0)));
        }
        if let Some(slant) = value
            .field(fields::FONT_STYLE)
            .and_then(vm::ValueRef::as_u64)
            .and_then(FontStyleKeyword::from_hash)
        {
            style = style.with_font_style(Some(match slant {
                FontStyleKeyword::Normal => FontStyle::Normal,
                FontStyleKeyword::Italic => FontStyle::Italic,
            }));
        }
        if let Some(weight) = value.field(fields::FONT_WEIGHT).and_then(span_weight) {
            style = style.with_weight(Some(weight));
        }
        if let Some(spacing) = value
            .field(fields::LETTER_SPACING)
            .and_then(|field| units.for_font().value_pixels(field))
        {
            style = style.with_letter_spacing(Some(spacing));
        }
    }
    style
}

fn span_weight(value: vm::ValueRef<'_>) -> Option<FontWeight> {
    let weight = value
        .as_i64()
        .filter(|weight| (1..=1000).contains(weight))?;
    Some(FontWeight::new(weight as f32))
}

pub(super) fn background(style: &mut NodeStyle, value: vm::ValueRef<'_>) {
    if let Some(color) = value.as_color() {
        style.background = color;
        if let Some(decoration) = &mut style.decoration {
            decoration.gradient = None;
        }
    } else if let Some(gradient) = value.as_gradient() {
        style.decoration.get_or_insert_default().gradient =
            Some(gradient_paint(&gradient, GradientColorSpace::Linear).into());
    }
}

pub(super) fn gradient_paint(
    gradient: &vm::GradientValue,
    color_space: GradientColorSpace,
) -> GradientView<'_> {
    let stops = gradient.stops();
    match gradient.kind {
        vm::GradientKind::Linear => GradientView::Linear {
            angle: gradient.angle,
            stops,
            color_space,
        },
        vm::GradientKind::Radial => GradientView::Radial {
            center: gradient.center,
            radius: [0.5; 2],
            stops,
            color_space,
        },
        vm::GradientKind::Conic => GradientView::Conic {
            center: gradient.center,
            start_angle: gradient.angle,
            stops,
            color_space,
        },
    }
}
