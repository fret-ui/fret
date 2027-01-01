//! Limit Canvas2D replay to the changed ink of the prepared window.
#![forbid(unsafe_code)]
use crate::frame::Size;
use fret_core::paint::PaintBoundsCache;
use fret_core::text::TextLayoutCache;
use fret_render::{DamageRegion, DrawCmd, DrawList, Homography2d, Rect};
use std::hash::{DefaultHasher, Hasher};

#[derive(Default)]
pub(super) struct Ink {
    bounds: PaintBoundsCache,
    previous: Vec<(u64, Option<Rect>)>,
    current: Vec<(u64, Option<Rect>)>,
    scopes: Vec<(u64, Homography2d)>,
}

impl Ink {
    pub(super) fn update(
        &mut self,
        list: &DrawList,
        text: &TextLayoutCache,
        size: Size,
    ) -> DamageRegion {
        self.current.clear();
        self.scopes.clear();
        for cmd in list.commands() {
            let mut hash = DefaultHasher::new();
            let (parent, world) = self
                .scopes
                .last()
                .copied()
                .unwrap_or((0, Homography2d::IDENTITY));
            hash.write_u64(parent);
            list.hash_command(cmd, &mut hash);
            match cmd {
                DrawCmd::PushClip(_) => self.scopes.push((hash.finish(), world)),
                DrawCmd::PushTransform(id) => {
                    // A checkmark uses two local quads in one rotated coordinate space.
                    let Some(&matrix) = list.transform(*id) else {
                        self.previous.clear();
                        return DamageRegion::FULL;
                    };
                    let local = Homography2d::from_mat4_z0(matrix);
                    self.scopes.push((hash.finish(), world.compose(local)));
                }
                DrawCmd::PopClip | DrawCmd::PopTransform => {
                    self.scopes.pop();
                }
                DrawCmd::GlyphRun { .. } | DrawCmd::SdfQuad { .. } => {
                    // Variable font runs can lack conservative ink bounds. Only
                    // changes to those runs require a full replay.
                    let mut rect = self.bounds.local_bounds(list, cmd, text, size.scale);
                    if world != Homography2d::IDENTITY {
                        rect = rect.and_then(|r| world.bounds(r));
                    }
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
        let [width, height] = size.viewport().size();
        damage.clip_to_bounds(Rect::new(0., 0., width, height))
    }
}
