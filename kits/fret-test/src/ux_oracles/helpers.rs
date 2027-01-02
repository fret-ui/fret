use std::{iter::successors, time::Duration};

use fret_core::{NodeId, UiTree, WakeDemand, WakeReason, semantics::SemanticsRole};
use fret_render::{Color, Gradient, QuadDecoration, Rect};

use crate::{Finder, FretTester, TestError, semantics::has_area};

use super::{DEFAULT_FRACTIONAL_DPI_SCALES, DEFAULT_TEMPORAL_SAMPLES_MS};

/// Computes the effective painted opacity of `id`, multiplying ancestor opacities up to its
/// enclosing layer root (matching Fret's paint order).
pub fn effective_node_opacity(tree: &UiTree, id: NodeId) -> f32 {
    let mut opacity = 1.0_f32;
    let mut current = Some(id);
    while let Some(node) = current {
        let local = tree
            .style(node)
            .map_or(1.0, |style| clamp_opacity(style.opacity));
        opacity *= local;
        if opacity <= 0.0 || tree.layers().is_layer_root(node) {
            break;
        }
        current = tree.parent(node);
    }
    clamp_opacity(opacity)
}

/// Computes the visible rectangle of `node` clipped against the surface viewport, every clipping
/// ancestor along its active clip axes, and any enclosing local portal panel surface clip.
pub fn effective_visible_rect(tree: &UiTree, node: NodeId, viewport: [f32; 2]) -> Option<Rect> {
    if !tree.is_painted(node) || ancestor_placement_hidden(tree, node) {
        return None;
    }
    let bounds = tree.visual_bounds(node)?;
    if !has_area(bounds) {
        return None;
    }
    let mut rect = bounds.intersection(Rect::new(0.0, 0.0, viewport[0], viewport[1]))?;
    let mut current = node;
    while !tree.layers().is_layer_root(current) {
        let Some(parent) = tree.parent(current) else {
            break;
        };
        let axes = tree.clip_axes(parent);
        if axes != [false; 2] {
            let clip = tree.layout_box_model(parent).and_then(|boxes| {
                let border = boxes.border();
                let padding = boxes.padding();
                tree.visual_rect(
                    parent,
                    Rect::new(
                        padding.x - border.x,
                        padding.y - border.y,
                        padding.width,
                        padding.height,
                    ),
                )
            })?;
            let mut axis_clip = clip;
            if !axes[0] {
                axis_clip.x = rect.x;
                axis_clip.width = rect.width;
            }
            if !axes[1] {
                axis_clip.y = rect.y;
                axis_clip.height = rect.height;
            }
            rect = rect.intersection(axis_clip)?;
        }
        current = parent;
    }
    if let Some(portal_clip) = tree.portal_panel_surface_clip(current) {
        rect = rect.intersection(portal_clip)?;
    }
    has_area(rect).then_some(rect)
}

#[derive(Debug, Clone)]
pub(super) struct NodePalette {
    pub(super) bg: Color,
    pub(super) foreground: Color,
    pub(super) border: Color,
    pub(super) decoration: Option<QuadDecoration>,
}

pub(super) fn point_hits_node(ui: &FretTester, point: [f32; 2], target: NodeId) -> bool {
    let hit = ui.tree.hit_test(ui.root(), point);
    successors(hit, |&id| {
        ui.tree
            .parent(id)
            .filter(|_| id != ui.root() && !ui.tree.layers().is_layer_root(id))
    })
    .any(|id| id == target)
}

/// Runs `body` across `scales` with `screen_overlay = true`, always restoring the original
/// overlay mode and scale factor and propagating both probe and restore failures without dropping.
pub(super) fn run_with_fractional_scales<T>(
    ui: &mut FretTester,
    scales: &[f32],
    mut body: impl FnMut(&mut FretTester, f32) -> Result<T, String>,
) -> Result<Vec<(f32, T)>, String> {
    let scales = if scales.is_empty() {
        DEFAULT_FRACTIONAL_DPI_SCALES
    } else {
        scales
    };
    let original_scale = ui.scale_factor();
    let original_overlay = ui.screen_overlay;
    let mut results = Vec::with_capacity(scales.len());
    let mut probe_err: Option<String> = None;

    ui.set_screen_overlay(true);
    for &scale in scales {
        if let Err(err) = ui
            .set_scale_factor(scale)
            .and_then(|()| ui.pump(Duration::ZERO).map(|_| ()))
        {
            probe_err = Some(format!("scale={scale} pump failed: {err}"));
            break;
        }
        match body(ui, scale) {
            Ok(value) => results.push((scale, value)),
            Err(err) => {
                probe_err = Some(err);
                break;
            }
        }
    }

    ui.set_screen_overlay(original_overlay);
    let restore_err = ui
        .set_scale_factor(original_scale)
        .and_then(|()| ui.pump(Duration::ZERO).map(|_| ()))
        .err()
        .map(|err| format!("restore scale={original_scale} pump failed: {err}"));

    match (probe_err, restore_err) {
        (None, None) => Ok(results),
        (Some(p), None) => Err(p),
        (None, Some(r)) => Err(r),
        (Some(p), Some(r)) => Err(format!("{p}; additionally {r}")),
    }
}

pub(super) fn node_structural_path(tree: &UiTree, node: NodeId) -> String {
    let mut segments = Vec::new();
    let mut cur = Some(node);
    while let Some(id) = cur {
        let ordinal = tree
            .parent(id)
            .and_then(|parent| tree.children(parent).iter().position(|&c| c == id))
            .unwrap_or(0);
        let segment = match tree.key(id).filter(|k| !k.is_empty()) {
            Some(key) => format!("#{key}[{ordinal}]"),
            None => format!("@{ordinal}"),
        };
        segments.push(segment);
        if tree.layers().is_layer_root(id) {
            break;
        }
        cur = tree.parent(id);
    }
    segments.reverse();
    segments.join("/")
}

pub(super) fn overlay_context_tag(tree: &UiTree, node: NodeId) -> String {
    let mut cur = Some(node);
    while let Some(id) = cur {
        if tree.layers().is_layer_root(id) {
            let generation = tree.layer_open_generation(id).unwrap_or(0);
            return format!("layer:{}@gen={generation}", node_structural_path(tree, id));
        }
        cur = tree.parent(id);
    }
    "base".to_owned()
}

fn has_occluding_surface(style: &fret_core::NodeStyle) -> bool {
    style.background.a >= 0.5
        || style
            .decoration
            .as_ref()
            .is_some_and(|deco| deco.gradient.is_some())
}

fn is_semantic_panel_candidate(ui: &FretTester, node: NodeId) -> bool {
    let part = ui.mounted_part(node);
    if matches!(
        part,
        Some(
            "content"
                | "panel"
                | "surface"
                | "dialog"
                | "menu"
                | "listbox"
                | "sheet"
                | "drawer"
                | "popover"
                | "options"
        )
    ) {
        return true;
    }
    if let Some(sem) = ui.tree.semantic_node(node)
        && matches!(
            sem.role,
            SemanticsRole::Dialog
                | SemanticsRole::AlertDialog
                | SemanticsRole::Menu
                | SemanticsRole::ListBox
        )
    {
        return true;
    }
    let key = ui.tree.key(node).unwrap_or("");
    key.ends_with("_panel")
        || key.ends_with("-panel")
        || key.ends_with("_content")
        || key.ends_with("-content")
        || key.ends_with("_options")
        || key.ends_with("_menu")
}

/// Resolves the actual occluding panel inside an overlay wrapper/layer root:
/// 1. Prefers explicit panel/content parts, dialog/menu/listbox roles, or panel-keyed surfaces
///    that paint an occluding fill (`background.a >= 0.5` or gradient);
/// 2. Otherwise selects the largest painted occluding surface box in the layer without stopping
///    on a transparent border wrapper or picking a small decorative child icon.
pub(super) fn resolve_overlay_panel(ui: &FretTester, root: NodeId) -> NodeId {
    let tree = &ui.tree;
    let mut best_semantic_surface: Option<(f32, NodeId)> = None;
    let mut best_any_surface: Option<(f32, NodeId)> = None;
    let mut best_semantic_any: Option<(f32, NodeId)> = None;

    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if node != root && tree.layers().is_layer_root(node) {
            continue;
        }
        if !tree.is_painted(node) {
            continue;
        }
        let area = tree
            .visual_bounds(node)
            .filter(|&b| has_area(b))
            .map_or(0.0, |b| b.width * b.height);
        let semantic = is_semantic_panel_candidate(ui, node);
        let occluding = tree
            .style(node)
            .is_some_and(|style| has_occluding_surface(&style));

        if occluding && area > 0.0 {
            if semantic && best_semantic_surface.is_none_or(|(best, _)| area > best) {
                best_semantic_surface = Some((area, node));
            }
            if best_any_surface.is_none_or(|(best, _)| area > best) {
                best_any_surface = Some((area, node));
            }
        } else if semantic && area > 0.0 && best_semantic_any.is_none_or(|(best, _)| area > best) {
            best_semantic_any = Some((area, node));
        }

        for &child in tree.children(node) {
            stack.push(child);
        }
    }

    if let Some((_, id)) = best_semantic_surface {
        return id;
    }
    if let Some((_, id)) = best_any_surface {
        return id;
    }
    if let Some((_, id)) = best_semantic_any {
        return id;
    }
    root
}

pub(super) fn enclosing_layer_root(tree: &UiTree, id: NodeId) -> Option<NodeId> {
    successors(Some(id), |&n| tree.parent(n)).find(|&n| tree.layers().is_layer_root(n))
}

pub(super) fn ancestor_placement_hidden(tree: &UiTree, id: NodeId) -> bool {
    successors(Some(id), |&n| tree.parent(n)).any(|n| {
        tree.layers().contains(n)
            && (!tree.is_painted(n) || tree.visual_bounds(n).is_none_or(|b| !has_area(b)))
    })
}

pub(super) fn resolve_single_panel(
    ui: &FretTester,
    finder: &Finder<'_>,
    at_ms: u64,
) -> Result<NodeId, String> {
    if let Finder::Id(id) = finder {
        return ui
            .tree
            .kind(*id)
            .map(|_| *id)
            .ok_or_else(|| format!("panel node {id:?} was despawned at t={at_ms}ms"));
    }
    let snapshot = ui.snapshot();
    let matches = finder.find(&snapshot);
    match matches.as_slice() {
        [single] => Ok(*single),
        [] => Err(format!(
            "panel finder {finder:?} matched 0 nodes at t={at_ms}ms"
        )),
        many => Err(format!(
            "panel finder {finder:?} matched {} nodes ({many:?}) at t={at_ms}ms; expected 1",
            many.len()
        )),
    }
}

pub(super) fn normalized_schedule(samples_ms: &[u64]) -> Vec<u64> {
    let mut schedule = if samples_ms.is_empty() {
        DEFAULT_TEMPORAL_SAMPLES_MS.to_vec()
    } else {
        samples_ms.to_vec()
    };
    schedule.sort_unstable();
    schedule.dedup();
    schedule
}

pub(super) fn settle_bounded(
    ui: &mut FretTester,
    max_frames: usize,
) -> Result<crate::Frame, TestError> {
    ui.settle(Duration::from_secs_f64(1.0 / 60.0), max_frames.max(1))
}

pub(super) fn settle_respecting_continuous(
    ui: &mut FretTester,
    max_frames: usize,
    allowed_continuous_wakes: &[WakeReason],
) -> Result<crate::Frame, TestError> {
    if allowed_continuous_wakes.is_empty() {
        return settle_bounded(ui, max_frames);
    }
    let step = Duration::from_secs_f64(1.0 / 60.0);
    let limit = max_frames.max(1);
    let continuous_window = limit.min(30);
    for frame_idx in 0..limit {
        let frame = ui.pump(step)?;
        let active = collect_wake_reasons(ui);
        let pending_motion = match frame.wake {
            WakeDemand::Parked => false,
            WakeDemand::ContinuousFrame => true,
            WakeDemand::OneShotDeadline { .. } => active.iter().any(|reason| {
                matches!(
                    reason,
                    WakeReason::Animation
                        | WakeReason::Transition
                        | WakeReason::Entrance
                        | WakeReason::Exit
                        | WakeReason::Flip
                        | WakeReason::Scroll
                )
            }),
        };
        if !frame.motion_busy && !pending_motion {
            return Ok(frame);
        }
        // On intentionally continuous demos (e.g., Skeleton pulse / Spinner / Carousel autoplay),
        // stop once transient enter/exit/transition motion finishes and only allowed wake reasons remain.
        if frame_idx + 1 >= continuous_window
            && !active.is_empty()
            && active
                .iter()
                .all(|reason| allowed_continuous_wakes.contains(reason))
        {
            return Ok(frame);
        }
    }
    Err(TestError::Unsettled(limit))
}

pub(super) fn clamp_opacity(value: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

pub(super) fn capture_node_palette(tree: &UiTree, node: NodeId) -> Option<NodePalette> {
    let style = tree.style(node)?;
    Some(NodePalette {
        bg: style.background,
        foreground: tree.node_foreground(node),
        border: style.border_color,
        decoration: style.decoration,
    })
}

fn color_delta(a: Color, b: Color) -> f32 {
    (a.r - b.r)
        .abs()
        .max((a.g - b.g).abs())
        .max((a.b - b.b).abs())
        .max((a.a - b.a).abs())
}

fn gradient_delta(a: Option<&Gradient>, b: Option<&Gradient>) -> f32 {
    match (a, b) {
        (None, None) => 0.0,
        (Some(_), None) | (None, Some(_)) => 1.0,
        (Some(ga), Some(gb)) => {
            let sa = ga.stops();
            let sb = gb.stops();
            let max_len = sa.len().max(sb.len());
            let mut delta = 0.0_f32;
            for i in 0..max_len {
                let ca = sa.get(i).map_or(Color::TRANSPARENT, |s| s.color);
                let cb = sb.get(i).map_or(Color::TRANSPARENT, |s| s.color);
                delta = delta.max(color_delta(ca, cb));
            }
            delta
        }
    }
}

fn decoration_delta(a: Option<&QuadDecoration>, b: Option<&QuadDecoration>) -> f32 {
    let default = QuadDecoration::default();
    let da = a.unwrap_or(&default);
    let db = b.unwrap_or(&default);
    let mut delta = 0.0_f32;
    if da.ring_width > 0.0 || db.ring_width > 0.0 {
        delta = delta.max(color_delta(da.ring_color, db.ring_color));
    }
    let shadow_len = da.shadows.len().max(db.shadows.len());
    for i in 0..shadow_len {
        let ca = da.shadows.get(i).map_or(Color::TRANSPARENT, |s| s.color());
        let cb = db.shadows.get(i).map_or(Color::TRANSPARENT, |s| s.color());
        delta = delta.max(color_delta(ca, cb));
    }
    if let (Some(ba), Some(bb)) = (&da.border_colors, &db.border_colors) {
        delta = delta
            .max(color_delta(ba.top, bb.top))
            .max(color_delta(ba.right, bb.right))
            .max(color_delta(ba.bottom, bb.bottom))
            .max(color_delta(ba.left, bb.left));
    } else if da.border_colors.is_some() != db.border_colors.is_some() {
        delta = delta.max(1.0);
    }
    delta = delta.max(gradient_delta(da.gradient.as_ref(), db.gradient.as_ref()));
    delta = delta.max(gradient_delta(
        da.border_gradient.as_deref(),
        db.border_gradient.as_deref(),
    ));
    delta
}

pub(super) fn palette_delta_parts(a: &NodePalette, b: &NodePalette) -> (f32, f32) {
    let base = color_delta(a.bg, b.bg)
        .max(color_delta(a.foreground, b.foreground))
        .max(color_delta(a.border, b.border));
    let deco = decoration_delta(a.decoration.as_ref(), b.decoration.as_ref());
    (base.max(deco), deco)
}

fn linear_to_srgb(c: f32) -> f32 {
    let clamped = if c.is_finite() {
        c.clamp(0.0, 1.0)
    } else {
        0.0
    };
    if clamped <= 0.003_130_8 {
        12.92 * clamped
    } else {
        1.055 * clamped.powf(1.0 / 2.4) - 0.055
    }
}

pub(super) fn relative_luminance(color: Color) -> f32 {
    0.2126 * color.r.clamp(0.0, 1.0)
        + 0.7152 * color.g.clamp(0.0, 1.0)
        + 0.0722 * color.b.clamp(0.0, 1.0)
}

pub(super) fn is_chromatic_accent(color: Color, min_chroma: f32) -> bool {
    if color.a <= 0.01 {
        return false;
    }
    let r = linear_to_srgb(color.r);
    let g = linear_to_srgb(color.g);
    let b = linear_to_srgb(color.b);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    (max - min) >= min_chroma
}

pub(super) fn node_label(tree: &UiTree, id: NodeId) -> Option<String> {
    tree.semantic_node(id)
        .and_then(|sem| sem.label.as_deref().map(str::to_owned))
        .or_else(|| tree.text_content(id).map(|t| t.as_str().to_owned()))
}

pub(super) fn collect_wake_reasons(ui: &FretTester) -> Vec<WakeReason> {
    let now_ns = ui.tree.frame_monotonic_ns();
    let mut reasons = Vec::new();
    if let Some(snapshot) = ui.tree.surface_wake_snapshot(ui.root(), now_ns) {
        for source in &snapshot.sources {
            if !reasons.contains(&source.reason) {
                reasons.push(source.reason);
            }
        }
    }
    if ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), now_ns)
        .demand()
        != WakeDemand::Parked
        && !reasons.contains(&WakeReason::Controller)
    {
        reasons.push(WakeReason::Controller);
    }
    reasons
}

pub(super) fn describe_wake_sources(ui: &FretTester) -> Vec<String> {
    let now_ns = ui.tree.frame_monotonic_ns();
    let mut out = Vec::new();
    if let Some(snapshot) = ui.tree.surface_wake_snapshot(ui.root(), now_ns) {
        for source in &snapshot.sources {
            let reason = match source.reason {
                WakeReason::Caret => "Caret",
                WakeReason::Animation => "Animation",
                WakeReason::Transition => "Transition",
                WakeReason::Entrance => "Entrance",
                WakeReason::Exit => "Exit",
                WakeReason::Flip => "Flip",
                WakeReason::Scroll => "Scroll",
                WakeReason::Toast => "Toast",
                WakeReason::Tooltip => "Tooltip",
                WakeReason::TextEffect => "TextEffect",
                WakeReason::Controller => "Controller",
                other => {
                    out.push(format!("{other:?}"));
                    continue;
                }
            };
            if let Some(owner) = source.owner {
                let node = owner.node();
                let key = ui.tree.key(node).unwrap_or("");
                let label = node_label(&ui.tree, node).unwrap_or_default();
                out.push(format!(
                    "{reason}(node={node:?}, key={key:?}, label={label:?})"
                ));
            } else {
                out.push(reason.to_owned());
            }
        }
    }
    if ui
        .base
        .surface_timer_wake_demand(&ui.tree, ui.root(), now_ns)
        .demand()
        != WakeDemand::Parked
    {
        out.push("Controller(base_timer)".to_owned());
    }
    out
}

pub(super) fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(msg) = payload.downcast_ref::<&str>() {
        (*msg).to_owned()
    } else if let Some(msg) = payload.downcast_ref::<String>() {
        msg.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SplitMix64(u64);

impl SplitMix64 {
    pub(super) fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub(super) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}
