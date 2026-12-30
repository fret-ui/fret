//! Scene setup and oracles shared by the registry and craft integration tests.

use std::{
    borrow::Borrow,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use fret_core::{
    InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId, UiTree,
    layout::{Direction, ViewportMetrics},
    observe::UiSnapshot,
    text::{Blob, TextContent},
};
use fret_data::{
    DataStore, SurfaceEnvironment, UiBlueprint, UiValue,
    patch::{CompiledModule, CustomTagSpec, EnvironmentScope, MountOptions},
};
use fret_render::{Affine2d, Color, DrawCmd, GlyphRunSource, PixelSnap, PositionedGlyph, Rect};
use fret_test::{
    Finder, FretTester,
    golden::{CpuGoldenRenderer, RgbaImage},
};
use fret_tooling::oracle::{
    LayoutInput, LayoutIssue, LayoutIssueKind, LayoutPolicy, Measurements, OracleVerdict,
    TextContrastInput, TextContrastPaint, inspect_layout_in_viewport, inspect_text_contrast,
};

pub const INTER: &[u8] = include_bytes!("../../assets/fret-ui-app/fonts/InterVariable.ttf");
pub const MONO: &[u8] = include_bytes!("../../assets/fret-ui-app/fonts/JetBrainsMonoVariable.ttf");
pub const APP_FONTS: &[&[u8]] = &[INTER, MONO];

#[track_caller]
pub fn register_fonts(ui: &mut FretTester, fonts: &[&'static [u8]]) {
    for &bytes in fonts {
        assert_eq!(
            ui.text_cache()
                .register_font_blob(Blob::new(Arc::new(bytes))),
            1,
            "expected one face in the {}-byte fixture font",
            bytes.len(),
        );
    }
}

#[track_caller]
pub fn pin_fonts(ui: &mut FretTester, fonts: &[&'static [u8]]) {
    ui.text_cache().font_collection_mut().clear();
    register_fonts(ui, fonts);
}

pub fn surface_environment(size: [f32; 2]) -> SurfaceEnvironment {
    SurfaceEnvironment::new(ViewportMetrics::new(size), 1.0, 1.0)
}

pub fn publish_environment(ui: &mut FretTester, environment: SurfaceEnvironment) {
    ui.set_environment(environment);
}

pub fn key_down(ui: &mut FretTester, code: KeyCode) {
    modified_key_down(ui, code, Modifiers::default());
}

pub fn modified_key_down(
    ui: &mut FretTester,
    code: KeyCode,
    modifiers: Modifiers,
) -> InputResponse {
    ui.dispatch(InputEvent::KeyDown {
        stroke: KeyStroke::logical(code, modifiers),
        repeat: false,
    })
}

pub fn set_fixture_locale(store: &mut DataStore, direction: Direction) {
    let locale = if direction == Direction::Rtl {
        "ar"
    } else {
        "en-US"
    };
    store.set_system_locale(Some(locale), direction);
}

#[track_caller]
pub fn mount_tracked(
    blueprint: UiBlueprint,
    entry: &str,
    size: (f32, f32),
    tags: &[CustomTagSpec],
    store: DataStore,
) -> FretTester {
    FretTester::mount_with_options(
        blueprint,
        entry,
        size,
        tags,
        store,
        MountOptions {
            track_changes: true,
            ..MountOptions::default()
        },
    )
    .unwrap()
}

/// Mounts a packaged `Scene` with deterministic typefaces and a settled initial frame.
#[derive(Debug)]
#[must_use]
pub struct SceneBuilder {
    module: Arc<CompiledModule>,
    environment: SurfaceEnvironment,
    direction: Direction,
    store: DataStore,
    screen_overlay: bool,
    fonts: &'static [&'static [u8]],
}

impl SceneBuilder {
    #[track_caller]
    pub fn new(source: &str, viewport: [u32; 2]) -> Self {
        Self::from_compiled(compile_scene(source, "Scene"), viewport)
    }

    pub fn from_compiled(module: Arc<CompiledModule>, viewport: [u32; 2]) -> Self {
        Self {
            module,
            environment: SurfaceEnvironment::new(
                ViewportMetrics::new(viewport.map(|p| p as f32)),
                96.0,
                1.0,
            )
            .with(|environment| environment.reduced_motion = Some(true)),
            direction: Direction::Ltr,
            store: DataStore::new(),
            screen_overlay: true,
            fonts: APP_FONTS,
        }
    }

    pub fn viewport(mut self, viewport: ViewportMetrics) -> Self {
        self.environment.viewport = viewport;
        self
    }

    pub fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    pub fn font_scale(mut self, scale: f32) -> Self {
        self.environment = self.environment.with_font_scale(scale);
        self
    }

    pub fn reduced_motion(mut self, enabled: bool) -> Self {
        self.environment.reduced_motion = Some(enabled);
        self
    }

    pub fn pointer_coarse(mut self) -> Self {
        self.environment.pointer_coarse = true;
        self
    }

    pub fn high_contrast(mut self, enabled: bool) -> Self {
        self.environment.high_contrast = enabled;
        self
    }

    pub fn store(mut self, store: DataStore) -> Self {
        self.store = store;
        self
    }

    pub fn screen_overlay(mut self, enabled: bool) -> Self {
        self.screen_overlay = enabled;
        self
    }

    pub fn fonts(mut self, fonts: &'static [&'static [u8]]) -> Self {
        self.fonts = fonts;
        self
    }

    #[track_caller]
    pub fn mount(self) -> FretTester {
        self.mount_named("Scene")
    }

    #[track_caller]
    fn mount_named(self, context: &str) -> FretTester {
        self.mount_frames(context, &[Duration::ZERO, Duration::from_millis(16)])
    }

    /// Inspect the very first painted frame before any transitions advance.
    #[track_caller]
    pub fn mount_first_frame(self) -> FretTester {
        self.mount_frames("Scene", &[Duration::ZERO])
    }

    #[track_caller]
    fn mount_frames(self, context: &str, frames: &[Duration]) -> FretTester {
        let Self {
            module,
            environment,
            direction,
            mut store,
            screen_overlay,
            fonts,
        } = self;
        set_fixture_locale(&mut store, direction);
        let mut ui = FretTester::mount_compiled(
            module,
            "Scene",
            environment.viewport.size.into(),
            store,
            MountOptions {
                environment: EnvironmentScope::Initial(environment),
                ..MountOptions::default()
            },
        )
        .unwrap_or_else(|err| panic!("{context}: {err:?}"));
        ui.set_environment(environment);
        ui.tree
            .set_reduced_motion(environment.reduced_motion == Some(true));
        pin_fonts(&mut ui, fonts);
        ui.set_screen_overlay(screen_overlay);
        for &frame in frames {
            ui.pump(frame)
                .unwrap_or_else(|err| panic!("{context}: {err:?}"));
        }
        ui
    }
}

#[track_caller]
pub fn compile_scene(source: &str, context: &str) -> Arc<CompiledModule> {
    fret_test::test_support::package_fixture::compile_fixture(
        crate::package_fixtures::packages(),
        source,
        &[],
        crate::package_fixtures::standard_tags(),
    )
    .unwrap_or_else(|err| panic!("{context}: {err:?}"))
}

#[track_caller]
pub fn only<'a>(ui: &FretTester, finder: impl Borrow<Finder<'a>>) -> NodeId {
    only_in_snapshot(&ui.snapshot(), finder.borrow())
}

#[track_caller]
pub fn only_in_snapshot(snapshot: &UiSnapshot, finder: &Finder<'_>) -> NodeId {
    let matches = finder.find(snapshot);
    assert_eq!(
        matches.len(),
        1,
        "expected one match for {finder:?}, got {matches:?}"
    );
    matches[0]
}

/// Looks up a tree key on surfaces where repeated component-local keys are permitted.
#[track_caller]
pub fn keyed(ui: &FretTester, key: &str) -> NodeId {
    ui.tree
        .find_by_key(ui.root(), key)
        .unwrap_or_else(|| panic!("missing fixture node {key}"))
}

pub fn record<'a>(fields: impl IntoIterator<Item = (&'a str, UiValue)>) -> UiValue {
    UiValue::Object(Arc::new(
        fields
            .into_iter()
            .map(|(key, value)| (key.into(), value))
            .collect(),
    ))
}

#[track_caller]
pub fn rects_overlap(a: Rect, b: Rect, eps: f32) -> bool {
    a.x + a.width > b.x + eps
        && b.x + b.width > a.x + eps
        && a.y + a.height > b.y + eps
        && b.y + b.height > a.y + eps
}

#[track_caller]
pub fn find_plain_text(tree: &UiTree, text: &str) -> Option<NodeId> {
    tree.node_ids().find(|&id| {
        matches!(tree.text_content(id), Some(TextContent::Plain(s)) if s == text)
            && tree
                .bounds(id)
                .is_some_and(|b| b.width > 0.0 && b.height > 0.0)
    })
}

#[track_caller]
pub fn required_text(ui: &FretTester, caption: &str) -> NodeId {
    let nodes: Vec<_> = ui
        .tree
        .node_ids()
        .filter(|&id| {
            ui.tree.is_painted(id)
                && matches!(ui.tree.text_content(id), Some(TextContent::Plain(s)) if s == caption)
        })
        .collect();
    let [node]: [_; 1] = nodes
        .try_into()
        .unwrap_or_else(|nodes| panic!("expected one painted {caption:?}, got {nodes:?}"));
    required_bounds(ui, node);
    node
}

#[track_caller]
pub fn required_bounds(ui: &FretTester, node: NodeId) -> Rect {
    assert!(ui.tree.is_painted(node), "{node:?} is hidden");
    let rect = ui.tree.visual_bounds(node).expect("target has no geometry");
    assert!(
        [rect.x, rect.y, rect.width, rect.height]
            .into_iter()
            .all(f32::is_finite)
            && rect.width > 0.0
            && rect.height > 0.0,
        "{node:?} has invalid geometry: {rect:?}"
    );
    rect
}

#[track_caller]
pub fn assert_layout_clean(ui: &mut FretTester, viewport: [u32; 2], scale: f32, fixture: &str) {
    assert_layout_with_clip_exceptions(ui, viewport, scale, fixture, |_, _, _, _| false);
}

/// Enforces clean layout AND zero `TextTruncation` anomalies except on explicitly allowlisted texts.
#[track_caller]
pub fn assert_layout_with_truncation_allowlist(
    ui: &mut FretTester,
    viewport: [u32; 2],
    scale: f32,
    fixture: &str,
    allowed_truncated: &[&str],
) {
    assert_layout_issues(ui, viewport, scale, fixture, |tree, issue| {
        match issue.kind {
            LayoutIssueKind::InvalidRect
            | LayoutIssueKind::ZeroWidth
            | LayoutIssueKind::ZeroHeight
            | LayoutIssueKind::ChildOverflow { .. } => true,
            LayoutIssueKind::TextTruncation => !tree
                .text_content(issue.node)
                .is_some_and(|text| allowed_truncated.contains(&text.as_str())),
            _ => false,
        }
    });
}

#[track_caller]
pub fn assert_layout_with_clip_exceptions(
    ui: &mut FretTester,
    viewport: [u32; 2],
    scale: f32,
    fixture: &str,
    expected_clip: impl Fn(&UiTree, NodeId, NodeId, [f32; 4]) -> bool,
) {
    assert_layout_issues(ui, viewport, scale, fixture, |tree, issue| {
        match issue.kind {
            LayoutIssueKind::InvalidRect
            | LayoutIssueKind::ZeroWidth
            | LayoutIssueKind::ZeroHeight => true,
            LayoutIssueKind::ChildOverflow { container } => !issue
                .finding
                .overflow_px
                .is_some_and(|overflow| expected_clip(tree, issue.node, container, overflow)),
            _ => false,
        }
    });
}

#[track_caller]
fn assert_layout_issues(
    ui: &mut FretTester,
    viewport: [u32; 2],
    scale: f32,
    fixture: &str,
    fails: impl Fn(&UiTree, &LayoutIssue) -> bool,
) {
    let root = ui.root();
    let (tree, text) = ui.tree_and_text_cache();
    let inspection = inspect_layout_in_viewport(
        LayoutInput {
            tree,
            root,
            source: None,
            text,
            text_scale: scale,
            policy: LayoutPolicy::Preview,
        },
        viewport_rect(viewport),
    );
    let failures: Vec<_> = inspection
        .issues
        .iter()
        .filter(|issue| fails(tree, issue))
        .map(|issue| {
            (
                &issue.kind,
                issue.node,
                std::iter::successors(Some(issue.node), |&node| tree.parent(node))
                    .filter_map(|node| tree.key(node).map(|key| (node, key)))
                    .collect::<Vec<_>>(),
                tree.text_content(issue.node),
                &issue.finding.measurements,
            )
        })
        .collect();
    assert!(
        failures.is_empty(),
        "{fixture}: layout failures: {failures:?}"
    );
}

#[track_caller]
fn viewport_rect([width, height]: [u32; 2]) -> Rect {
    Rect::new(0.0, 0.0, width as f32, height as f32)
}

pub fn paint_commands(ui: &FretTester) -> impl Iterator<Item = (&DrawCmd, Affine2d)> {
    let list = ui.draw_list();
    let mut transforms = vec![Affine2d::IDENTITY];
    list.commands().iter().filter_map(move |cmd| {
        match cmd {
            DrawCmd::PushTransform(id) => {
                let [x, y, _, offset] = *list.transform(*id).unwrap();
                let affine =
                    Affine2d::from_cols([x[0], x[1]], [y[0], y[1]], [offset[0], offset[1]]);
                transforms.push(transforms.last().unwrap().compose(affine));
            }
            DrawCmd::PopTransform => {
                transforms.pop().unwrap();
            }
            _ => return Some((cmd, *transforms.last().unwrap())),
        }
        None
    })
}

/// Compare the resolved progress edge with the first visible digit in the same field.
#[track_caller]
pub fn assert_scrub_paint_order(ui: &FretTester, fill: NodeId, input: NodeId) {
    let track = ui.tree.parent(fill).unwrap();
    assert_eq!(ui.tree.children(track), &[fill, input]);
    let edge = required_bounds(ui, *ui.tree.children(fill).last().unwrap());
    let editor = required_bounds(ui, input);
    assert_eq!(edge.height, 2.);
    let mut painted = false;
    for (cmd, world) in paint_commands(ui) {
        match cmd {
            DrawCmd::SdfQuad { bounds, fill, .. }
                if world.bounds(*bounds) == edge && fill.a > 0. =>
            {
                painted = true
            }
            DrawCmd::GlyphRun {
                source: GlyphRunSource::Text { start, count },
                ..
            } => {
                for glyph in &ui.draw_list().glyphs()[*start as usize..(*start + *count) as usize] {
                    let [x, y] = world.point([glyph.x, glyph.y]);
                    if editor.contains(x, y) {
                        assert!(
                            painted && y < edge.y,
                            "edge {edge:?} must precede digits in {editor:?}"
                        );
                        return;
                    }
                }
            }
            _ => {}
        }
    }
    panic!("no numeric glyphs in {editor:?}");
}

pub fn text_glyphs(ui: &FretTester) -> impl Iterator<Item = (Color, PositionedGlyph)> {
    text_glyphs_with_clip(ui).map(|(color, glyph, _)| (color, glyph))
}

pub fn text_glyphs_with_clip(
    ui: &FretTester,
) -> impl Iterator<Item = (Color, PositionedGlyph, Option<Rect>)> {
    let list = ui.draw_list();
    let mut clips = Vec::<Rect>::new();
    paint_commands(ui)
        .filter_map(move |(cmd, world)| {
            let (start, count, color) = match cmd {
                DrawCmd::PushClip(shape) => {
                    let bounds = list
                        .resolve_clip(*shape, PixelSnap::new(ui.scale_factor(), world))
                        .unwrap()
                        .coarse_bounds(world);
                    clips.push(clips.last().map_or(bounds, |parent| {
                        parent.intersection(bounds).unwrap_or_default()
                    }));
                    return None;
                }
                DrawCmd::PopClip => {
                    clips.pop().unwrap();
                    return None;
                }
                DrawCmd::GlyphRun {
                    source:
                        GlyphRunSource::Text { start, count }
                        | GlyphRunSource::PrivateText { start, count },
                    color,
                    ..
                } => (*start as usize, *count as usize, *color),
                _ => return None,
            };
            let clip = clips.last().copied();
            Some(
                list.glyphs()[start..start + count]
                    .iter()
                    .copied()
                    .map(move |mut glyph| {
                        [glyph.x, glyph.y] = world.point([glyph.x, glyph.y]);
                        (color, glyph, clip)
                    }),
            )
        })
        .flatten()
}

#[track_caller]
pub fn luminance(color: Color) -> f32 {
    0.2126 * color.r + 0.7152 * color.g + 0.0722 * color.b
}

#[track_caller]
pub fn pixel_luminance([r, g, b, a]: [u8; 4]) -> f32 {
    luminance(Color::from_srgb8(r, g, b, a))
}

#[track_caller]
pub fn contrast_ratio(a: f32, b: f32) -> f32 {
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[track_caller]
pub fn color_contrast(a: Color, b: Color) -> f32 {
    contrast_ratio(luminance(a), luminance(b))
}

pub fn composite_over(foreground: Color, background: Color) -> Color {
    let alpha = foreground.a;
    Color::from_linear(
        foreground.r * alpha + background.r * (1.0 - alpha),
        foreground.g * alpha + background.g * (1.0 - alpha),
        foreground.b * alpha + background.b * (1.0 - alpha),
        1.0,
    )
}

#[track_caller]
pub fn contrast_over(foreground: Color, background: Color) -> f32 {
    color_contrast(composite_over(foreground, background), background)
}

#[track_caller]
pub fn assert_drawlist_text_contrast(
    ui: &mut FretTester,
    viewport: [u32; 2],
    context: &str,
    high_contrast: bool,
    root_font_size: f32,
) {
    assert_drawlist_text_contrast_with_required(
        ui,
        viewport,
        context,
        high_contrast,
        root_font_size,
        &[],
    );
}

/// Verifies WCAG contrast on every painted text node, resolving `NeedsReview` (gradient,
/// rounded-corner, or translucent backdrops) empirically via rendered foreground/backdrop
/// CPU pixel sampling so no text silently passes via `NeedsReview`.
/// Every label listed in `required_labels` MUST produce an explicit `Pass` verdict.
#[track_caller]
pub fn assert_drawlist_text_contrast_with_required(
    ui: &mut FretTester,
    viewport: [u32; 2],
    context: &str,
    high_contrast: bool,
    root_font_size: f32,
    required_labels: &[&str],
) {
    let root = ui.root();
    let backdrop = ui
        .tree
        .style(root)
        .map(|style| style.background)
        .filter(|color| color.a >= 0.999)
        .unwrap_or(Color::WHITE);
    let viewport_rect = viewport_rect(viewport);
    let draw = ui.draw_list().clone();
    let scale = ui.scale_factor();
    let paint = {
        let (tree, text) = ui.tree_and_text_cache();
        TextContrastPaint::capture(tree, root, text, &draw, scale, viewport_rect, backdrop)
    };
    let empty_uris = std::collections::BTreeMap::new();
    let mut checked = 0usize;
    let mut violations = Vec::new();
    let mut verified_labels = std::collections::BTreeSet::<String>::new();
    let modal_roots: Vec<NodeId> = ui
        .tree
        .surface_layers(root)
        .filter(|layer| layer.kind == fret_core::behaviors::LayerKind::Modal)
        .map(|layer| layer.root)
        .collect();
    let mut needs_review = Vec::<(NodeId, String, Rect, f32, f32)>::new();

    for id in ui.tree.node_ids() {
        let Some(finding) = inspect_text_contrast(TextContrastInput {
            tree: &ui.tree,
            node: id,
            source: None,
            file_uris: &empty_uris,
            viewport: viewport_rect,
            paint: &paint,
            root_font_size,
            high_contrast,
        }) else {
            continue;
        };
        let label = ui
            .tree
            .text_content(id)
            .map(|t| t.as_str().to_owned())
            .unwrap_or_default();
        match finding.verdict {
            OracleVerdict::Pass => {
                checked += 1;
                verified_labels.insert(label);
            }
            OracleVerdict::Fail => {
                checked += 1;
                violations.push(format!("{label:?}: {:?}", finding.measurements));
            }
            OracleVerdict::NeedsReview => {
                let eff_opacity: f32 = std::iter::successors(Some(id), |&n| ui.tree.parent(n))
                    .filter_map(|n| ui.tree.style(n).map(|s| s.opacity))
                    .product();
                // Skip intentionally invisible text nodes (e.g., resting opacity: 0.0 overlays).
                if eff_opacity <= 0.001 {
                    continue;
                }
                // Background controls dimmed behind an active modal dialog scrim are inert.
                let required = required_labels.contains(&label.as_str());
                if !modal_roots.is_empty() && !required {
                    let inside_modal = std::iter::successors(Some(id), |&n| ui.tree.parent(n))
                        .any(|n| modal_roots.contains(&n));
                    if !inside_modal {
                        continue;
                    }
                }
                let min_ratio = match finding.measurements {
                    Measurements::Contrast { min, .. } => min,
                    _ => {
                        if high_contrast {
                            7.0
                        } else {
                            4.5
                        }
                    }
                };
                if let Some(bounds) = finding.visual_bounds {
                    needs_review.push((id, label, bounds, min_ratio, eff_opacity));
                } else {
                    violations.push(format!(
                        "{label:?}: NeedsReview without visual_bounds ({:?})",
                        finding.measurements
                    ));
                }
            }
        }
    }

    if !needs_review.is_empty() {
        ui.pump(Duration::ZERO).unwrap();
        let drawn_glyphs: Vec<(PositionedGlyph, Rect)> = text_glyphs_with_clip(ui)
            .filter_map(|(_, glyph, clip)| {
                let active = clip.unwrap_or(viewport_rect);
                let visible = active.intersection(viewport_rect)?;
                (visible.width > 0.0
                    && visible.height > 0.0
                    && glyph.x >= visible.x - 4.0
                    && glyph.x <= visible.x + visible.width + 4.0
                    && glyph.y >= visible.y - 4.0
                    && glyph.y <= visible.y + visible.height + 4.0)
                    .then_some((glyph, visible))
            })
            .collect();
        // Capture the pure rendered backdrop (text glyph runs suppressed) so compact
        // medium/bold labels like "Week" at subpixel y offsets are never contaminated by
        // their own anti-aliased glyph ink when sampling rendered-backdrop contrast.
        let rendered = CpuGoldenRenderer::default()
            .capture_backdrop(ui)
            .unwrap()
            .image;
        let [img_w, img_h] = rendered.size();
        for (id, label, bounds, min_ratio, eff_opacity) in needs_review {
            // Only evaluate NeedsReview nodes that actually emitted visible glyphs inside an
            // active DrawList clip rect (nodes scrolled outside a ScrollView scissor are clipped
            // out and not painted on screen; required_labels still enforces presence below).
            let visible_clip = drawn_glyphs
                .iter()
                .filter(|(g, _)| {
                    g.x >= bounds.x - 2.0
                        && g.x <= bounds.x + bounds.width + 2.0
                        && g.y >= bounds.y - 2.0
                        && g.y <= bounds.y + bounds.height + 2.0
                })
                .filter_map(|(_, clip)| bounds.intersection(*clip))
                .reduce(|a, b| {
                    let min_x = a.x.min(b.x);
                    let min_y = a.y.min(b.y);
                    let max_x = (a.x + a.width).max(b.x + b.width);
                    let max_y = (a.y + a.height).max(b.y + b.height);
                    Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
                });
            let Some(sample_bounds) = visible_clip else {
                continue;
            };
            let x0 = ((sample_bounds.x * scale).floor() as i32).clamp(0, img_w as i32) as u32;
            let y0 = ((sample_bounds.y * scale).floor() as i32).clamp(0, img_h as i32) as u32;
            let x1 = (((sample_bounds.x + sample_bounds.width) * scale).ceil() as i32)
                .clamp(0, img_w as i32) as u32;
            let y1 = (((sample_bounds.y + sample_bounds.height) * scale).ceil() as i32)
                .clamp(0, img_h as i32) as u32;
            if x0 >= x1 || y0 >= y1 {
                continue;
            }
            let fg = ui.tree.node_foreground(id);
            let fg_eff = Color::from_linear(fg.r, fg.g, fg.b, fg.a * eff_opacity);
            // Sample across the text bounding box on the glyph-free backdrop image without
            // mutating UiTree. Every pixel reflects the true composited surface/gradient
            // behind the glyphs, with zero glyph-ink contamination.
            let step_x = ((x1 - x0) / 32).max(1);
            let step_y = ((y1 - y0) / 8).max(1);
            let mut box_ratios = Vec::<f32>::new();
            let mut py = y0;
            while py < y1 {
                let mut px = x0;
                while px < x1 {
                    let [r, g, b, a] = rendered.pixel(px, py).unwrap();
                    let bg = composite_over(Color::from_srgb8(r, g, b, a), backdrop);
                    box_ratios.push(contrast_over(fg_eff, bg));
                    px += step_x;
                }
                py += step_y;
            }
            if box_ratios.is_empty() {
                continue;
            }
            box_ratios.sort_by(|a, b| a.total_cmp(b));
            let measured = box_ratios[box_ratios.len() / 2];
            checked += 1;
            if measured >= min_ratio {
                verified_labels.insert(label);
            } else {
                violations.push(format!(
                    "{label:?} ({id:?}): rendered-backdrop contrast {measured:.2} < min {min_ratio:.2} (samples={})",
                    box_ratios.len()
                ));
            }
        }
    }

    for &required in required_labels {
        if !verified_labels.contains(required) {
            violations.push(format!(
                "required label {required:?} did not receive an explicit contrast Pass verdict (verified={verified_labels:?})"
            ));
        }
    }

    assert!(
        checked > 0,
        "{context}: contrast oracle found zero enforceable text samples"
    );
    assert!(
        violations.is_empty(),
        "{context}: DrawList/pixel WCAG text contrast failures ({checked} checked):\n{}",
        violations.join("\n")
    );
}

#[track_caller]
pub fn save_capture(image: &RgbaImage, path: &Path) {
    image
        .save_png(path)
        .unwrap_or_else(|err| panic!("{}: {err}", path.display()));
}

fn capture_path(name: &str) -> Option<PathBuf> {
    std::env::var_os("FRET_CRAFT_CAPTURE_DIR").map(|dir| PathBuf::from(dir).join(name))
}

#[track_caller]
pub fn save_fixture_capture(image: &RgbaImage, name: &str) {
    if let Some(path) = capture_path(name) {
        save_capture(image, &path);
    }
}

#[track_caller]
pub fn capture_fixture(ui: &mut FretTester, name: &str) {
    if let Some(path) = capture_path(name) {
        ui.pump(Duration::ZERO).unwrap();
        #[cfg(feature = "registry-goldens")]
        let image = fret_test::golden::GoldenRenderer::new()
            .unwrap()
            .capture(ui, ui.viewport().size.map(|n| n as u32))
            .unwrap()
            .image;
        #[cfg(not(feature = "registry-goldens"))]
        let image = fret_test::golden::CpuGoldenRenderer::default()
            .capture(ui)
            .unwrap()
            .image;
        save_capture(&image, &path);
    }
}

/// One surface configuration. Explicit rows preserve intentional pairings such as narrow at 2×.
#[derive(Debug, Clone, Copy)]
pub struct MatrixCase {
    pub viewport: [u32; 2],
    pub direction: Direction,
    pub text_scale: f32,
}

impl MatrixCase {
    pub const fn new(viewport: [u32; 2]) -> Self {
        Self {
            viewport,
            direction: Direction::Ltr,
            text_scale: 1.0,
        }
    }

    pub const fn direction(mut self, direction: Direction) -> Self {
        self.direction = direction;
        self
    }

    pub const fn text_scale(mut self, text_scale: f32) -> Self {
        self.text_scale = text_scale;
        self
    }

    pub fn scene(self, module: Arc<CompiledModule>) -> SceneBuilder {
        SceneBuilder::from_compiled(module, self.viewport)
            .direction(self.direction)
            .font_scale(self.text_scale)
    }
}

#[derive(Debug, Clone, Copy)]
pub enum LayoutCheck {
    ValidRects,
    Clean,
}

/// Crosses named fixtures (usually themes) with each surface configuration.
/// Each fixture is compiled once and mounted with a fresh store for every case.
#[derive(Debug)]
#[must_use]
pub struct CraftMatrix<'a> {
    cases: &'a [MatrixCase],
    layout: Option<LayoutCheck>,
    text_contrast: bool,
}

impl<'a> CraftMatrix<'a> {
    pub fn new(cases: &'a [MatrixCase]) -> Self {
        Self {
            cases,
            layout: None,
            text_contrast: false,
        }
    }

    pub fn product(
        viewports: &[[u32; 2]],
        directions: &[Direction],
        text_scales: &[f32],
    ) -> Vec<MatrixCase> {
        viewports
            .iter()
            .flat_map(|&viewport| {
                directions.iter().flat_map(move |&direction| {
                    text_scales.iter().map(move |&text_scale| MatrixCase {
                        viewport,
                        direction,
                        text_scale,
                    })
                })
            })
            .collect()
    }

    pub fn layout(mut self, check: LayoutCheck) -> Self {
        self.layout = Some(check);
        self
    }

    pub fn text_contrast(mut self) -> Self {
        self.text_contrast = true;
        self
    }

    #[track_caller]
    pub fn run<T, S: AsRef<str>>(
        self,
        fixtures: &[(&str, T)],
        source: impl FnMut(&str, &T) -> S,
        check: impl FnMut(&T, MatrixCase, FretTester, &str),
    ) {
        self.run_with_setup(fixtures, source, |_, _, scene| scene, check);
    }

    #[track_caller]
    pub fn run_with_setup<T, S: AsRef<str>>(
        self,
        fixtures: &[(&str, T)],
        mut source: impl FnMut(&str, &T) -> S,
        mut setup: impl FnMut(&T, MatrixCase, SceneBuilder) -> SceneBuilder,
        mut check: impl FnMut(&T, MatrixCase, FretTester, &str),
    ) {
        assert!(
            !fixtures.is_empty() && !self.cases.is_empty(),
            "empty craft matrix"
        );
        for (name, fixture) in fixtures {
            let module = compile_scene(source(name, fixture).as_ref(), name);
            for &case in self.cases {
                let MatrixCase {
                    viewport: [width, height],
                    direction,
                    text_scale,
                } = case;
                let context = format!("{name} {direction:?} {width}x{height} @{text_scale}x");
                let scene = setup(fixture, case, case.scene(Arc::clone(&module)));
                let env = scene.environment;
                let mut ui = scene.mount_named(&context);
                match self.layout {
                    Some(LayoutCheck::ValidRects) => assert_layout_issues(
                        &mut ui,
                        case.viewport,
                        text_scale,
                        &context,
                        |_, issue| issue.kind == LayoutIssueKind::InvalidRect,
                    ),
                    Some(LayoutCheck::Clean) => {
                        assert_layout_clean(&mut ui, case.viewport, text_scale, &context)
                    }
                    None => {}
                }
                if self.text_contrast {
                    assert_drawlist_text_contrast(
                        &mut ui,
                        case.viewport,
                        &context,
                        env.high_contrast,
                        env.viewport.root_font_size,
                    );
                }
                check(fixture, case, ui, &context);
            }
        }
    }
}
