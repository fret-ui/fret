//! Retains text reveal, effects, and editor paint overrides.

use super::super::{BundleError, FretBundle, tree_error, vm};
use fret_core::{NodeId, UiTree, text::RevealLimit};
use fret_loader::schema::VisibleCharsModeKeyword;
use fret_render::Color;

#[derive(Default, Clone, Copy)]
pub(super) struct TextReveal {
    pub(super) writing_mode: Option<fret_core::text::WritingMode>,
    pub(super) text_orientation: Option<fret_core::text::TextOrientation>,
    pub(super) text_box_trim: Option<fret_core::text::TextBoxTrim>,
    pub(super) reveal: Option<RevealLimit>,
    pub(super) visible_chars_mode: Option<fret_core::text::VisibleCharsMode>,
    pub(super) text_effect: Option<Option<fret_core::text::TextEffect>>,
    pub(super) caret_color: Option<Option<fret_render::Color>>,
    pub(super) selection_color: Option<Option<fret_render::Color>>,
    pub(super) placeholder_color: Option<Option<fret_render::Color>>,
}

impl TextReveal {
    pub(super) fn project_chars(&mut self, value: vm::ValueRef<'_>) {
        if value.is_null() == Ok(true) {
            if !matches!(self.reveal, Some(RevealLimit::Ratio(_))) {
                self.reveal = Some(RevealLimit::All);
            }
        } else if let Some(count) = value
            .as_i64()
            .and_then(|n| u32::try_from(n).ok())
            .or_else(|| value.as_u64().and_then(|n| u32::try_from(n).ok()))
        {
            self.reveal = Some(RevealLimit::Chars(count));
        }
    }

    pub(super) fn project_ratio(&mut self, value: vm::ValueRef<'_>) {
        if value.is_null() == Ok(true) {
            if !matches!(self.reveal, Some(RevealLimit::Chars(_))) {
                self.reveal = Some(RevealLimit::All);
            }
        } else if let Some(ratio) = value.as_f64().filter(|n| (0.0..=1.0).contains(n)) {
            self.reveal = Some(RevealLimit::Ratio(ratio as f32));
        }
    }

    pub(super) fn project_mode(
        &mut self,
        value: vm::ValueRef<'_>,
        bundle: &FretBundle,
        tree: &vm::Scratch<'_>,
    ) {
        let mode = value
            .as_u64()
            .and_then(VisibleCharsModeKeyword::from_hash)
            .or_else(|| {
                let text = value.as_text()?.resolve(tree, bundle.text_bytes())?;
                VisibleCharsModeKeyword::from_name(match text {
                    "before-shaping" => "before_shaping",
                    "after-shaping" => "after_shaping",
                    name => name,
                })
            });
        if let Some(mode) = mode {
            use fret_core::text::VisibleCharsMode as M;
            self.visible_chars_mode = Some(match mode {
                VisibleCharsModeKeyword::BeforeShaping => M::BeforeShaping,
                VisibleCharsModeKeyword::AfterShaping => M::AfterShaping,
            });
        }
    }

    pub(super) fn project_effect(
        &mut self,
        value: vm::ValueRef<'_>,
        bundle: &FretBundle,
        tree: &vm::Scratch<'_>,
    ) {
        if value.is_null() == Ok(true) {
            self.text_effect = Some(None);
        } else if let Some(effect) = value
            .as_text()
            .and_then(|text| text.resolve(tree, bundle.text_bytes()))
            .and_then(crate::patch::parse_text_effect)
        {
            self.text_effect = Some(effect);
        }
    }

    pub(super) fn project_color(target: &mut Option<Option<Color>>, value: vm::ValueRef<'_>) {
        if value.is_null() == Ok(true) {
            *target = Some(None);
        } else if let Some(color) = value.as_color() {
            *target = Some(Some(color));
        }
    }

    const REVEAL: u16 = 1 << 0;
    const MODE: u16 = 1 << 1;
    const EFFECT: u16 = 1 << 2;
    const CARET: u16 = 1 << 3;
    const SELECTION: u16 = 1 << 4;
    const PLACEHOLDER: u16 = 1 << 5;

    const WRITING: u16 = 1 << 6;
    const ORIENTATION: u16 = 1 << 7;
    const TEXT_BOX_TRIM: u16 = 1 << 8;

    fn mask(&self) -> u16 {
        (u16::from(self.writing_mode.is_some()) * Self::WRITING)
            | (u16::from(self.text_orientation.is_some()) * Self::ORIENTATION)
            | (u16::from(self.text_box_trim.is_some()) * Self::TEXT_BOX_TRIM)
            | (u16::from(self.reveal.is_some()) * Self::REVEAL)
            | (u16::from(self.visible_chars_mode.is_some()) * Self::MODE)
            | (u16::from(self.text_effect.is_some()) * Self::EFFECT)
            | (u16::from(self.caret_color.is_some()) * Self::CARET)
            | (u16::from(self.selection_color.is_some()) * Self::SELECTION)
            | (u16::from(self.placeholder_color.is_some()) * Self::PLACEHOLDER)
    }

    pub(super) fn publish(
        self,
        tree: &mut UiTree,
        id: NodeId,
        previous_mask: u16,
    ) -> Result<u16, BundleError> {
        let mask = self.mask();
        if mask == 0 && previous_mask == 0 {
            return Ok(0);
        }
        if tree.text_content(id).is_none() {
            return Ok(0);
        }
        let mut style = tree.text_style(id).cloned().unwrap_or_default();
        if (mask | previous_mask) & Self::WRITING != 0 {
            style.writing_mode = self.writing_mode.unwrap_or_default();
        }
        if (mask | previous_mask) & Self::ORIENTATION != 0 {
            style.text_orientation = self.text_orientation.unwrap_or_default();
        }
        if (mask | previous_mask) & Self::TEXT_BOX_TRIM != 0 {
            style.text_box_trim = self.text_box_trim.unwrap_or_default();
        }
        if (mask | previous_mask) & Self::REVEAL != 0 {
            style.reveal = self.reveal.unwrap_or_default();
        }
        if let Some(mode) = self.visible_chars_mode {
            style.visible_chars_mode = mode;
        } else if previous_mask & Self::MODE != 0 {
            style.visible_chars_mode = fret_core::text::VisibleCharsMode::AfterShaping;
        }
        if let Some(effect) = self.text_effect {
            style.text_effect = effect;
        } else if previous_mask & Self::EFFECT != 0 {
            style.text_effect = None;
        }
        if let Some(color) = self.caret_color {
            style.caret_color = color;
        } else if previous_mask & Self::CARET != 0 {
            style.caret_color = None;
        }
        if let Some(color) = self.selection_color {
            style.selection_color = color;
        } else if previous_mask & Self::SELECTION != 0 {
            style.selection_color = None;
        }
        if let Some(color) = self.placeholder_color {
            style.placeholder_color = color;
        } else if previous_mask & Self::PLACEHOLDER != 0 {
            style.placeholder_color = None;
        }
        let next = (style != fret_core::text::TextStyle::default()).then_some(style);
        tree.node_mut(id)
            .map_err(tree_error)?
            .set_text_style(next)
            .map_err(tree_error)?;
        Ok(mask)
    }
}
