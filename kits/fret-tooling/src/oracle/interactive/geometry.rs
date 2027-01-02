use fret_core::{InputContext, InputDeviceId, NodeId, SeatId, UiTree, paint::PaintCache};
use fret_render::{Color, Rect};

pub(super) const EPS: f32 = 1.0;

pub(super) fn input_route(surface: NodeId, seat: SeatId) -> InputContext<'static> {
    InputContext::new(surface, seat, InputDeviceId::DEFAULT)
}

pub(super) fn quad_rect_matches_owner(quad: Rect, owner: Rect) -> bool {
    const TOL: f32 = 2.0;
    (quad.x - owner.x).abs() <= TOL
        && (quad.y - owner.y).abs() <= TOL
        && (quad.width - owner.width).abs() <= TOL
        && (quad.height - owner.height).abs() <= TOL
}

pub(super) fn paint_owner_matches(
    tree: &UiTree,
    paint: &PaintCache,
    root: NodeId,
    owner: NodeId,
    band: Rect,
) -> bool {
    let Some(records) = paint.inspect_paint_bounds(tree.id(), root) else {
        return true;
    };
    let mut saw_any_record = false;
    let mut matched = false;
    for (record_owner, footprint) in records {
        saw_any_record = true;
        if record_owner != owner {
            continue;
        }
        if footprint.is_none_or(|rect| band.intersection(inflate_rect(rect, 4.0)).is_some()) {
            matched = true;
            break;
        }
    }
    if !saw_any_record {
        return true;
    }
    matched
}

pub(in crate::oracle) fn surface_scroll_viewport(tree: &UiTree, scroller: NodeId) -> Option<Rect> {
    tree.scroll_viewport_rect(scroller)
        .and_then(|local| tree.visual_rect(scroller, local))
        .or_else(|| tree.visual_bounds(scroller))
}

pub(in crate::oracle) fn is_ancestor_of(tree: &UiTree, ancestor: NodeId, mut node: NodeId) -> bool {
    while let Some(parent) = tree.parent(node) {
        if parent == ancestor {
            return true;
        }
        node = parent;
    }
    false
}

pub(super) fn within_node(tree: &UiTree, node: NodeId, ancestor: NodeId) -> bool {
    node == ancestor || is_ancestor_of(tree, ancestor, node)
}

pub(super) fn close_color(a: Color, b: Color) -> bool {
    (a.r - b.r).abs() < 1e-3
        && (a.g - b.g).abs() < 1e-3
        && (a.b - b.b).abs() < 1e-3
        && (a.a - b.a).abs() < 1e-3
}

pub(super) fn close_rect(a: Rect, b: Rect) -> bool {
    (a.x - b.x).abs() < 0.25
        && (a.y - b.y).abs() < 0.25
        && (a.width - b.width).abs() < 0.25
        && (a.height - b.height).abs() < 0.25
}

pub(super) fn inflate_rect(rect: Rect, pad: f32) -> Rect {
    Rect::new(
        rect.x - pad,
        rect.y - pad,
        (rect.width + 2.0 * pad).max(0.0),
        (rect.height + 2.0 * pad).max(0.0),
    )
}

pub(super) fn visible_frame_strips(outer: Rect, inner: Rect, clip: Rect) -> (Vec<Rect>, bool) {
    let right = outer.x + outer.width;
    let bottom = outer.y + outer.height;
    let inner_right = inner.x + inner.width;
    let inner_bottom = inner.y + inner.height;
    let bands = [
        Rect::new(outer.x, outer.y, outer.width, (inner.y - outer.y).max(0.0)),
        Rect::new(
            outer.x,
            inner_bottom,
            outer.width,
            (bottom - inner_bottom).max(0.0),
        ),
        Rect::new(outer.x, inner.y, (inner.x - outer.x).max(0.0), inner.height),
        Rect::new(
            inner_right,
            inner.y,
            (right - inner_right).max(0.0),
            inner.height,
        ),
    ];
    let mut visible = Vec::new();
    let mut clipped = false;
    for band in bands
        .into_iter()
        .filter(|band| band.width > 0.0 && band.height > 0.0)
    {
        let hit = band.intersection(clip);
        clipped |= hit.is_none_or(|hit| !close_rect(hit, band));
        visible.extend(hit);
    }
    (visible, clipped)
}

pub(super) fn identity_matrix() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

pub(super) fn mul_mat4(a: [[f32; 4]; 4], b: [[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for col in 0..4 {
        for row in 0..4 {
            out[col][row] = a[0][row] * b[col][0]
                + a[1][row] * b[col][1]
                + a[2][row] * b[col][2]
                + a[3][row] * b[col][3];
        }
    }
    out
}

pub(super) fn transform_rect(m: [[f32; 4]; 4], rect: Rect) -> Rect {
    let corners = [
        [rect.x, rect.y],
        [rect.x + rect.width, rect.y],
        [rect.x, rect.y + rect.height],
        [rect.x + rect.width, rect.y + rect.height],
    ];
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for [x, y] in corners {
        let tx = m[0][0] * x + m[1][0] * y + m[3][0];
        let ty = m[0][1] * x + m[1][1] * y + m[3][1];
        let tw = m[0][3] * x + m[1][3] * y + m[3][3];
        let (px, py) = if tw.abs() > 1e-6 {
            (tx / tw, ty / tw)
        } else {
            (tx, ty)
        };
        min_x = min_x.min(px);
        min_y = min_y.min(py);
        max_x = max_x.max(px);
        max_y = max_y.max(py);
    }
    Rect::new(
        min_x,
        min_y,
        (max_x - min_x).max(0.0),
        (max_y - min_y).max(0.0),
    )
}
