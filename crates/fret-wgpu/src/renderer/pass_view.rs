//! Physical coordinates shared by root draws, prepasses and inline slots.

use super::{Bounds, RenderError};

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct PassView {
    pub(super) attachment_size: [u32; 2],
    pub(super) viewport: [f32; 6],
    pub(super) caller_scissor: [u32; 4],
}

impl PassView {
    pub(super) fn full([width, height]: [u32; 2]) -> Self {
        Self {
            attachment_size: [width, height],
            viewport: [0.0, 0.0, width as f32, height as f32, 0.0, 1.0],
            caller_scissor: [0, 0, width, height],
        }
    }

    pub(super) fn new(
        attachment_size: [u32; 2],
        viewport: [f32; 6],
        caller_scissor: [u32; 4],
    ) -> Self {
        Self {
            attachment_size,
            viewport,
            caller_scissor,
        }
    }

    pub(super) fn full_viewport(self) -> bool {
        self.viewport == Self::full(self.attachment_size).viewport
    }

    pub(super) fn validate(self, backdrop: bool) -> Result<(), RenderError> {
        let [w, h] = self.attachment_size;
        if w == 0 || h == 0 {
            return Err(RenderError::InvalidAttachmentExtent);
        }
        let [x, y, width, height, min, max] = self.viewport.map(f64::from);
        if backdrop && !self.full_viewport() {
            return Err(RenderError::UnsupportedBackdropViewport);
        }
        if !(x >= 0.0
            && y >= 0.0
            && width > 0.0
            && height > 0.0
            && x + width <= f64::from(w)
            && y + height <= f64::from(h)
            && (0.0..=1.0).contains(&min)
            && (0.0..=1.0).contains(&max)
            && min <= max)
        {
            return Err(RenderError::InvalidViewport);
        }
        let [x, y, width, height] = self.caller_scissor;
        if x.checked_add(width).is_none_or(|right| right > w)
            || y.checked_add(height).is_none_or(|bottom| bottom > h)
        {
            return Err(if backdrop {
                RenderError::InvalidBackdropScissor
            } else {
                RenderError::InvalidScissor
            });
        }
        Ok(())
    }

    pub(super) fn apply(self, pass: &mut wgpu::RenderPass<'_>) {
        let [x, y, w, h, min, max] = self.viewport;
        pass.set_viewport(x, y, w, h, min, max);
        let [x, y, w, h] = self.caller_scissor;
        pass.set_scissor_rect(x, y, w, h);
    }

    pub(super) fn intersect(self, [x, y, width, height]: [u32; 4]) -> Option<[u32; 4]> {
        let [cx, cy, cw, ch] = self.caller_scissor;
        let right = x
            .saturating_add(width)
            .min(cx.saturating_add(cw))
            .min(self.attachment_size[0]);
        let bottom = y
            .saturating_add(height)
            .min(cy.saturating_add(ch))
            .min(self.attachment_size[1]);
        let (x, y) = (x.max(cx), y.max(cy));
        (x < right && y < bottom).then(|| [x, y, right - x, bottom - y])
    }

    // Half-open coverage at pixel centers, including fractional viewport origins.
    fn physical_scissor(self, [l, t, r, b]: [f64; 4]) -> Option<[u32; 4]> {
        if !(l < r && t < b) {
            return None;
        }
        let [x, y, w, h, ..] = self.viewport.map(f64::from);
        let [l, t, r, b] = [l.max(x), t.max(y), r.min(x + w), b.min(y + h)]
            .map(|value| (value - 0.5).ceil() as u32);
        self.intersect([l, t, r.saturating_sub(l), b.saturating_sub(t)])
    }

    pub(super) fn ndc_bounds_to_scissor(self, bounds: [f32; 4]) -> Option<[u32; 4]> {
        let [x, y, w, h, ..] = self.viewport.map(f64::from);
        let [left, min_y, right, max_y] = bounds.map(f64::from);
        self.physical_scissor([
            x + (1.0 + left) * w * 0.5,
            y + (1.0 - max_y) * h * 0.5,
            x + (1.0 + right) * w * 0.5,
            y + (1.0 - min_y) * h * 0.5,
        ])
    }

    pub(super) fn logical_rect_to_scissor(
        self,
        clip: Bounds,
        scale: f32,
        origin: [i64; 2],
    ) -> Option<[u32; 4]> {
        let [x, y, ..] = self.viewport.map(f64::from);
        let (x, y) = (x - origin[0] as f64, y - origin[1] as f64);
        let [l, t, r, b] = clip.as_array().map(|v| f64::from(v) * f64::from(scale));
        self.physical_scissor([x + l, y + t, x + r, y + b])
    }
}

#[test]
fn invalid_views_are_rejected_before_recording_and_extreme_edges_are_safe() {
    let mut view = PassView::full([64, 32]);
    for (component, value) in [
        (0, -1.0),
        (1, f32::NAN),
        (2, 65.0),
        (3, 0.0),
        (4, -0.01),
        (5, 1.01),
    ] {
        let mut invalid = view;
        invalid.viewport[component] = value;
        assert!(matches!(
            invalid.validate(false),
            Err(RenderError::InvalidViewport)
        ));
    }
    let inverted = PassView {
        viewport: [0.0, 0.0, 64.0, 32.0, 0.8, 0.2],
        ..view
    };
    assert!(matches!(
        inverted.validate(false),
        Err(RenderError::InvalidViewport)
    ));
    assert_eq!(
        view.ndc_bounds_to_scissor([-f32::MAX, -2.0, f32::MAX, 2.0]),
        Some([0, 0, 64, 32])
    );
    assert_eq!(view.ndc_bounds_to_scissor([1.0, 1.0, -1.0, -1.0]), None);
    assert_eq!(view.intersect([u32::MAX, 0, 10, 10]), None);
    view.caller_scissor = [63, 31, u32::MAX, u32::MAX];
    assert!(matches!(
        view.validate(false),
        Err(RenderError::InvalidScissor)
    ));
    assert_eq!(
        view.intersect([0, 0, u32::MAX, u32::MAX]),
        Some([63, 31, 1, 1])
    );
}
