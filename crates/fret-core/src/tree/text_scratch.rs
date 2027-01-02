use crate::tree::NodeCapabilities as Caps;
use std::{fmt, num::NonZeroU32, sync::Arc};

use fret_render::{Color, Gradient, GradientView};
use slotmap::{SlotMap, SparseSecondaryMap};

use crate::{
    DirtyFlags, NodeId, NodeKind, UiTree,
    runtime::{StrRef, TextLeafPayload},
    text::{
        ResolvedTextStyle, TextContent, TextDecoration, TextDecorationOverride,
        TextDecorationStyle, TextOverflow, TextShadow, TextStroke, TextStyle,
    },
};

use super::{KindColumn, NodeLinks, theme_scope::ThemeScopes, update_sparse};

#[derive(Debug, Default)]
pub(super) struct TextLeaf {
    payload: TextLeafPayload,
    has_options: bool,
    effects: TextEffects,
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct TextEffects {
    pub(crate) stroke: Option<TextStroke>,
    pub(crate) shadow: Option<TextShadow>,
    pub(crate) shadow_blur: f32,
}

impl TextEffects {
    pub(super) fn is_empty(self) -> bool {
        self.stroke.is_none() && self.shadow.is_none()
    }
}

pub(crate) fn resolve_text_decoration_in(
    id: NodeId,
    base: TextDecoration,
    overrides: &SparseSecondaryMap<NodeId, TextDecorationOverride>,
    theme_scopes: &ThemeScopes,
    links: &SlotMap<NodeId, NodeLinks>,
) -> TextDecoration {
    if let Some(decoration) = theme_scopes.frozen_decoration(id) {
        return decoration;
    }
    if overrides.is_empty() {
        return base;
    }
    let mut line = None;
    let mut style = None;
    let mut color = None;
    let mut thickness = None;
    let mut offset = None;
    let mut cursor = Some(id);
    let mut remaining = links.len();
    while let Some(node) = cursor {
        if remaining == 0 {
            break;
        }
        remaining -= 1;
        if let Some(ov) = overrides.get(node) {
            if line.is_none() {
                line = ov.line;
            }
            if style.is_none() {
                style = ov.style;
            }
            if color.is_none() {
                color = ov.color;
            }
            if thickness.is_none() {
                thickness = ov.thickness;
            }
            if offset.is_none() {
                offset = ov.offset;
            }
        }
        if node == id {
            // Leaf's own Rust-API `TextStyle::decoration` takes precedence over
            // ancestor `text_decoration_overrides`, while yielding to `id`'s own
            // `text_decoration_overrides`.
            if line.is_none() && !base.line.is_empty() {
                line = Some(base.line);
            }
            if style.is_none() && base.style != TextDecorationStyle::Solid {
                style = Some(base.style);
            }
            if color.is_none() && base.color.is_some() {
                color = base.color;
            }
            if thickness.is_none() && base.thickness.is_some() {
                thickness = base.thickness;
            }
            if offset.is_none() && base.offset.is_some() {
                offset = base.offset;
            }
        }
        if line.is_some()
            && style.is_some()
            && color.is_some()
            && thickness.is_some()
            && offset.is_some()
        {
            break;
        }
        if theme_scopes.is_typography_reset(node) {
            break;
        }
        cursor = theme_scopes.lexical_parent(node, links);
    }
    let mut resolved = base;
    if let Some(l) = line {
        resolved.line = l;
    }
    if let Some(s) = style {
        resolved.style = s;
    }
    if let Some(c) = color {
        resolved.color = Some(c);
    }
    if let Some(t) = thickness {
        resolved.thickness = Some(t);
    }
    if let Some(o) = offset {
        resolved.offset = Some(o);
    }
    resolved
}

impl KindColumn {
    pub(crate) fn text_content(&self, id: NodeId) -> Option<TextContent<'_>> {
        self.text_leaves
            .get(id)
            .and_then(|leaf| leaf.payload.cached_text.retained())
            .map(TextContent::Plain)
            .or_else(|| self[id].text_content())
    }

    pub(super) fn has_cached_text(&self, id: NodeId) -> bool {
        self.text_leaves
            .get(id)
            .is_some_and(|leaf| leaf.payload.cached_text.retained().is_some())
    }

    pub(crate) fn clear_cached_text(&mut self, id: NodeId) -> bool {
        let Some(leaf) = self.text_leaves.get_mut(id) else {
            return false;
        };
        if leaf.payload.cached_text.retained().is_none() {
            return false;
        }
        if leaf.has_options || !leaf.effects.is_empty() {
            leaf.payload.cached_text = Default::default();
        } else {
            self.text_leaves.remove(id);
        }
        true
    }

    pub(crate) fn has_leaf_ink_effects(&self, id: NodeId) -> bool {
        self.text_leaves.get(id).is_some_and(|leaf| {
            !leaf.effects.is_empty()
                || leaf.payload.text_outline.is_some()
                || leaf.payload.text_shadow.is_some()
        })
    }

    pub(crate) fn resolve_text_leaf<'a>(
        &'a self,
        id: NodeId,
        mut style: ResolvedTextStyle<'a>,
    ) -> ResolvedTextStyle<'a> {
        if let Some(leaf) = self.text_leaves.get(id).filter(|leaf| leaf.has_options) {
            let text_overflow = if leaf.payload.text_overflow != TextOverflow::Clip {
                leaf.payload.text_overflow
            } else if leaf.payload.truncate {
                TextOverflow::Ellipsis
            } else {
                TextOverflow::Clip
            };
            style.text_overflow = text_overflow;
            style.max_lines = leaf
                .payload
                .max_lines
                .map(NonZeroU32::from)
                .or_else(|| text_overflow.is_ellipsis().then_some(NonZeroU32::MIN));
        }
        style
    }
}

impl UiTree {
    /// Reuses frame string storage, retires completed explicit exit snapshots, and settles
    /// per-frame Mod quota diagnostics.
    ///
    /// Call once per frame when driving bindings manually. Mount publications in
    /// an active host frame share its preparation, including scratch and diagnostics.
    pub fn begin_frame(&mut self) {
        self.frame_generation = self.frame_generation.wrapping_add(1);
        self.frame_scratch.reset_frame();
        self.reclaim_exit_snapshots();
        self.check_mod_frame_quotas();
    }

    /// Monotonic counter incremented once per logical frame preparation (`begin_frame`).
    #[doc(hidden)]
    pub fn frame_generation(&self) -> u64 {
        self.frame_generation
    }

    /// Prepares scratch, exits and Mod quotas once for the given logical frame.
    /// Repeated or older host epochs leave the current frame intact.
    pub fn begin_frame_for_epoch(&mut self, epoch: u64) {
        if self
            .prepared_frame_epoch
            .is_none_or(|previous| epoch > previous)
        {
            self.prepared_frame_epoch = Some(epoch);
            self.begin_frame();
        }
    }

    /// The host frame currently accepting publications on this tree.
    #[doc(hidden)]
    pub fn active_frame_epoch(&self) -> Option<u64> {
        self.active_frame_epoch
    }

    /// Sets the lifetime of a host frame, including nested mount publications.
    #[doc(hidden)]
    pub fn set_active_frame_epoch(&mut self, epoch: Option<u64>) {
        self.active_frame_epoch = epoch;
    }

    /// Prepares a mount publication in its owning frame, or starts a standalone frame.
    #[doc(hidden)]
    pub fn begin_mount_frame(&mut self, epoch: Option<u64>) {
        if let Some(epoch) = self.active_frame_epoch.or(epoch) {
            self.begin_frame_for_epoch(epoch);
        } else {
            self.begin_frame();
        }
    }

    /// Keeps frame strings appended by a speculative evaluation only on success.
    /// The evaluation must stay in the same frame and must not publish scratch
    /// references on rejection. Other tree mutations are not rolled back.
    #[doc(hidden)]
    pub fn try_with_frame_scratch<T, E>(
        &mut self,
        evaluate: impl FnOnce(&mut Self) -> Result<Option<T>, E>,
    ) -> Result<Option<T>, E> {
        let checkpoint = self.frame_scratch.checkpoint();
        let result = evaluate(self);
        if !matches!(result, Ok(Some(_))) {
            self.frame_scratch.rollback(checkpoint);
        }
        result
    }

    /// Formats into the current frame's reusable UTF-8 buffer.
    pub fn format_into_scratch(&mut self, args: fmt::Arguments<'_>) -> Option<StrRef> {
        self.frame_scratch.write_fmt(args)
    }

    /// Copies borrowed text into the current frame's reusable UTF-8 buffer.
    pub fn push_scratch_str(&mut self, text: &str) -> Option<StrRef> {
        self.frame_scratch.push_str(text)
    }

    /// Resolves a string handle against the current frame or the supplied read-only bytes.
    pub fn resolve_str<'a>(&'a self, rom: &'a [u8], text: StrRef) -> Option<&'a str> {
        self.frame_scratch.resolve(rom, text)
    }

    /// Applies a frame-local string to an existing display text node.
    /// Returns whether the retained bytes changed.
    pub fn set_node_text_from_scratch(&mut self, id: NodeId, text: StrRef) -> bool {
        text.is_scratch() && self.set_node_text_from_str_ref(id, &[], text)
    }

    /// Copies a checked string into a plain display leaf's reusable storage.
    /// Editable or selectable text continues to use its existing document API.
    pub fn set_node_text_from_str_ref(&mut self, id: NodeId, rom: &[u8], text: StrRef) -> bool {
        if (!self.text_edits.is_empty() && self.text_edits.contains_key(id))
            || self.is_exiting_snapshot(id)
        {
            return false;
        }
        let Some(NodeKind::Text(_)) = self.kinds.get(id) else {
            return false;
        };
        let Some(next) = self.frame_scratch.resolve(rom, text) else {
            return false;
        };
        if matches!(self.kinds.text_content(id), Some(TextContent::Plain(text)) if text == next) {
            return false;
        }
        let fixed = !self.is_fresh_unlaid_layout_node(id)
            && self.text_change_preserves_layout(id, next, false);
        let Some(leaf) = self
            .kinds
            .text_leaves
            .entry(id)
            .map(|entry| entry.or_default())
        else {
            return false;
        };
        if !leaf.payload.cached_text.store(next) {
            return false;
        }
        if fixed {
            self.invalidate_fixed_text(id);
        } else {
            self.mark_dirty(
                id,
                DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
            );
        }
        true
    }

    /// Borrows the live text used for measurement, painting, and semantics.
    /// Frame-backed display text is retained here independently of the authored `NodeKind`.
    /// Masked editors keep plaintext exclusively in their zeroized `EditBuffer` rather than
    /// duplicating it into `NodeKind::Text`.
    pub fn text_content(&self, id: NodeId) -> Option<TextContent<'_>> {
        self.kinds.text_content(id)
    }

    /// Borrows the live text source for internal shaping, layout, and masked rendering.
    /// For editable or selectable plain text nodes, reads directly from `TextEditState`'s
    /// zeroized `EditBuffer` so masked fields never mirror plaintext into `NodeKind::Text`.
    pub(crate) fn shaping_text_content(&self, id: NodeId) -> Option<TextContent<'_>> {
        if matches!(self.kinds.get(id), Some(NodeKind::Text(_)))
            && let Some(edit) = self.text_edits.get(id)
        {
            return Some(TextContent::Plain(edit.draft()));
        }
        self.kinds.text_content(id)
    }

    /// Sets leaf-only options while keeping the leaf's current text and scratch capacity.
    /// The supplied `cached_text` is ignored.
    pub fn set_node_text_leaf_options(&mut self, id: NodeId, payload: TextLeafPayload) -> bool {
        if self.text_content(id).is_none() || self.is_exiting_snapshot(id) {
            return false;
        }
        let Some(leaf) = self
            .kinds
            .text_leaves
            .entry(id)
            .map(|entry| entry.or_default())
        else {
            return false;
        };
        let effective_overflow = if payload.text_overflow != TextOverflow::Clip {
            payload.text_overflow
        } else if payload.truncate {
            TextOverflow::Ellipsis
        } else {
            TextOverflow::Clip
        };
        let effective_truncate = effective_overflow != TextOverflow::Clip;
        let layout = !leaf.has_options
            || leaf.payload.truncate != effective_truncate
            || leaf.payload.text_overflow != effective_overflow
            || leaf.payload.max_lines != payload.max_lines;
        let paint = leaf.payload.text_outline != payload.text_outline
            || leaf.payload.text_shadow != payload.text_shadow;
        leaf.has_options = true;
        leaf.payload.truncate = effective_truncate;
        leaf.payload.text_overflow = effective_overflow;
        leaf.payload.max_lines = payload.max_lines;
        leaf.payload.text_outline = payload.text_outline;
        leaf.payload.text_shadow = payload.text_shadow;
        if paint {
            self.ink_extent_changed(id);
        }
        if layout || paint {
            let mut dirty = DirtyFlags::PAINT;
            dirty.set(DirtyFlags::LAYOUT | DirtyFlags::A11Y, layout);
            self.mark_dirty(id, dirty);
        }
        layout || paint
    }

    /// Clears leaf-only text options (`max_lines`/`truncate`) so node `TextStyle`
    /// controls shaping again, while preserving any retained cached text or paint effects.
    pub fn clear_node_text_leaf_options(&mut self, id: NodeId) -> bool {
        if self.is_exiting_snapshot(id) {
            return false;
        }
        let Some(leaf) = self.kinds.text_leaves.get_mut(id) else {
            return false;
        };
        if !leaf.has_options {
            return false;
        }
        leaf.has_options = false;
        leaf.payload.truncate = false;
        leaf.payload.text_overflow = TextOverflow::Clip;
        leaf.payload.max_lines = None;
        leaf.payload.text_outline = None;
        leaf.payload.text_shadow = None;
        if leaf.payload.cached_text.retained().is_none() && leaf.effects.is_empty() {
            self.kinds.text_leaves.remove(id);
        }
        self.mark_dirty(
            id,
            DirtyFlags::LAYOUT | DirtyFlags::PAINT | DirtyFlags::A11Y,
        );
        true
    }

    /// Borrows the active leaf-only options (`max_lines`/`truncate`) if explicitly set.
    pub fn node_text_leaf_options(&self, id: NodeId) -> Option<&TextLeafPayload> {
        let leaf = self.kinds.text_leaves.get(id)?;
        leaf.has_options.then_some(&leaf.payload)
    }

    /// Borrows the options and retained scratch text of a participating text leaf.
    pub fn node_text_leaf_payload(&self, id: NodeId) -> Option<&TextLeafPayload> {
        Some(&self.kinds.text_leaves.get(id)?.payload)
    }

    /// Publishes evaluated leaf paint expressions without changing shaping metrics.
    pub fn set_node_text_paints(
        &mut self,
        id: NodeId,
        stroke: Option<TextStroke>,
        shadow: Option<TextShadow>,
    ) {
        self.set_node_text_paints_with_blur(id, stroke, shadow, 0.);
    }

    /// Returns the resolved shadow radius in logical pixels for the text leaf.
    pub fn node_text_shadow_blur(&self, id: NodeId) -> Option<f32> {
        let effects = self.text_effects(id);
        effects.shadow.map(|_| effects.shadow_blur)
    }

    /// Publishes the text leaf's evaluated paint lengths, including the shadow radius.
    pub fn set_node_text_paints_with_blur(
        &mut self,
        id: NodeId,
        stroke: Option<TextStroke>,
        shadow: Option<TextShadow>,
        blur: f32,
    ) {
        if self.text_content(id).is_none() || self.is_exiting_snapshot(id) {
            return;
        }
        let effects = TextEffects {
            stroke,
            shadow,
            shadow_blur: if shadow.is_some() { blur.max(0.) } else { 0. },
        };
        if effects.is_empty() && !self.kinds.text_leaves.contains_key(id) {
            return;
        }
        if let Some(entry) = self.kinds.text_leaves.entry(id) {
            let leaf = entry.or_default();
            if leaf.effects != effects {
                let old = leaf.effects;
                leaf.effects = effects;
                if old.stroke.map(|s| s.width) != stroke.map(|s| s.width)
                    || old.shadow.map(|s| s.offset) != shadow.map(|s| s.offset)
                    || old.shadow_blur != effects.shadow_blur
                {
                    self.ink_extent_changed(id);
                }
                self.mark_dirty(id, DirtyFlags::PAINT);
            }
        }
    }

    /// Updates the leaf's glyph fill without changing its shaping metrics.
    pub fn set_node_text_gradient(&mut self, id: NodeId, gradient: Option<GradientView<'_>>) {
        if self.text_content(id).is_none() || self.is_exiting_snapshot(id) {
            return;
        }
        if let Some(style) = self.text_styles.get_mut(id) {
            if style.gradient.as_deref().map(Gradient::as_view) == gradient {
                return;
            }
            match (&mut style.gradient, gradient) {
                (Some(current), Some(next)) => Arc::make_mut(current).replace_from(next),
                (slot, next) => *slot = next.map(|view| Arc::new(view.into())),
            }
        } else if let Some(gradient) = gradient {
            self.note(id, Caps::TEXT);
            self.text_styles.insert(
                id,
                TextStyle::default().with(|style| style.gradient = Some(Arc::new(gradient.into()))),
            );
        } else {
            return;
        }
        self.mark_dirty(id, DirtyFlags::PAINT);
    }

    /// Publishes sparse inheritable text decoration overrides (`text_decoration*`).
    pub fn set_node_text_decoration(
        &mut self,
        id: NodeId,
        decoration: Option<TextDecorationOverride>,
    ) {
        if !self.links.contains_key(id) || self.is_exiting_snapshot(id) {
            return;
        }
        let decoration = decoration
            .map(TextDecorationOverride::normalized)
            .filter(|d| !d.is_empty());
        self.note(id, Caps::TEXT);
        if update_sparse(&mut self.text_decoration_overrides, id, decoration) {
            self.ink_extent_changed(id);
            self.mark_subtree_paint(id);
            self.mark_dirty(id, DirtyFlags::PAINT);
            self.layout.invalidate_text_envelope(id);
            if !self.children(id).is_empty() || self.theme_scopes.has_lexical_children(id) {
                self.layout.clear_text_envelopes();
                self.dirty_visuals = true;
                self.invalidate_global_paint();
            }
        }
    }

    pub(crate) fn resolve_node_text_decoration(
        &self,
        id: NodeId,
        base: TextDecoration,
    ) -> TextDecoration {
        resolve_text_decoration_in(
            id,
            base,
            &self.text_decoration_overrides,
            &self.theme_scopes,
            &self.links,
        )
    }

    pub(super) fn resolve_leaf_text_effects(&self, id: NodeId) -> TextEffects {
        let Some(leaf) = self.kinds.text_leaves.get(id) else {
            return TextEffects::default();
        };
        let raw = &leaf.payload;
        let resolve = |ink| self.resolve_leaf_ink(id, ink).unwrap_or(Color::TRANSPARENT);
        TextEffects {
            stroke: leaf.effects.stroke.or_else(|| {
                raw.text_outline.map(|outline| TextStroke {
                    width: outline.width,
                    color: resolve(outline.color),
                })
            }),
            shadow_blur: if leaf.effects.shadow.is_some() {
                leaf.effects.shadow_blur
            } else {
                raw.text_shadow.map_or(0., |shadow| shadow.blur)
            },
            shadow: leaf.effects.shadow.or_else(|| {
                raw.text_shadow.map(|shadow| TextShadow {
                    offset: shadow.offset,
                    color: resolve(shadow.color),
                })
            }),
        }
    }

    pub(crate) fn resolve_text_paint<'a>(
        &self,
        id: NodeId,
        mut style: ResolvedTextStyle<'a>,
    ) -> ResolvedTextStyle<'a> {
        let effects = self.text_effects(id);
        style.stroke = effects.stroke.or(style.stroke);
        style.shadow = effects.shadow.or(style.shadow);
        style.decoration = self.resolve_node_text_decoration(id, style.decoration);
        style
    }

    pub(crate) fn materialize_cached_text_for_editor(&mut self, id: NodeId) {
        if !self.kinds.has_cached_text(id) {
            return;
        }
        if let Some(TextContent::Plain(text)) = self.text_content(id) {
            let text = smol_str::SmolStr::new(text);
            if let Some(NodeKind::Text(authored)) = self.kinds.get_mut(id) {
                *authored = text;
            }
        }
        self.kinds.clear_cached_text(id);
    }
}
