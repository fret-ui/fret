//! Limit Canvas2D replay to the changed ink of the prepared window.
#![forbid(unsafe_code)]
use crate::frame::Size;
use fret_core::paint::PaintBoundsCache;
use fret_core::text::TextLayoutCache;
use fret_render::{DamageRegion, DrawCmd, DrawList, Rect};
use std::hash::{DefaultHasher, Hasher};

#[derive(Default)]
pub(super) struct Ink {
    bounds: PaintBoundsCache,
    previous: Vec<(u64, Option<Rect>)>,
    current: Vec<(u64, Option<Rect>)>,
    clips: Vec<u64>,
}

impl Ink {
    pub(super) fn update(
        &mut self,
        list: &DrawList,
        text: &TextLayoutCache,
        size: Size,
    ) -> DamageRegion {
        self.current.clear();
        self.clips.clear();
        for cmd in list.commands() {
            let mut hash = DefaultHasher::new();
            hash.write_u64(self.clips.last().copied().unwrap_or_default());
            list.hash_command(cmd, &mut hash);
            match cmd {
                DrawCmd::PushClip(_) => self.clips.push(hash.finish()),
                DrawCmd::PopClip => {
                    self.clips.pop();
                }
                DrawCmd::GlyphRun { .. } | DrawCmd::SdfQuad { .. } => {
                    // Variable font runs can lack conservative ink bounds. Only
                    // changes to those runs require a full replay.
                    let rect = self.bounds.local_bounds(list, cmd, text, size.scale);
                    self.current.push((hash.finish(), rect));
                }
                _ => {
                    self.previous.clear();
                    return DamageRegion::FULL;
                }
            }
        }
        std::mem::swap(&mut self.previous, &mut self.current);
        let (old, new) = (&self.current, &self.previous);
        if old.is_empty() {
            return DamageRegion::FULL;
        }
        // A grip, caret or menu can insert commands before unchanged widget labels.
        let suffix = old
            .iter()
            .rev()
            .zip(new.iter().rev())
            .take_while(|(a, b)| a == b)
            .count();
        let old = &old[..old.len() - suffix];
        let new = &new[..new.len() - suffix];
        let mut damage = DamageRegion::EMPTY;
        for i in 0..old.len().max(new.len()) {
            let a = old.get(i);
            let b = new.get(i);
            if a != b {
                for (_, r) in a.into_iter().chain(b) {
                    let Some(rect) = r else {
                        return DamageRegion::FULL;
                    };
                    damage.add(*rect);
                }
            }
        }
        let [width, height] = size.viewport().size;
        damage.clip_to_bounds(Rect::new(0., 0., width, height))
    }
}
