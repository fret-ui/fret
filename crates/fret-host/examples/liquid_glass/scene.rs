//! Optical showcase state, hit-testing, cached typography, and draw-list composition
//! for Fret's interactive Liquid Glass example.

use fret_core::{
    CursorIcon, InputEvent, KeyCode, NavDirection, PointerButton, PointerId,
    layout::Length,
    text::{FontWeight, ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle},
};
use fret_render::{
    BorderWidths, BoxShadow, ClipShape, Color, Corners, DrawCmd, DrawList, GradientColorSpace,
    GradientStop, GradientView, MaterialId, QuadDecorationView, QuadPaint, Rect,
    liquid_glass::LiquidGlassParams,
};

pub const WINDOW_SIZE: [u32; 2] = [1160, 700];
pub const MIN_WINDOW_SIZE: [u32; 2] = [860, 560];
pub const DEFAULT_MATERIAL_ID: MaterialId = MaterialId(1);
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
pub const LIQUID_GLASS_BLUR_RADIUS: f32 = 14.0;
#[cfg(feature = "backend-wgpu")]
pub const LIQUID_GLASS_BACKDROP_PADDING: f32 = 32.0;

const LENS_SIZE: [f32; 2] = [388.0, 140.0];
const DEFAULT_LENS_ORIGIN: [f32; 2] = [164.0, 296.0];
const CONTROL_CENTER_WIDTH: f32 = 340.0;
const CONTROL_CENTER_HEIGHT: f32 = 418.0;
const CONTRAST_STRIP_HEIGHT: f32 = 92.0;
const CANVAS_MARGIN: f32 = 36.0;
const NUDGE_STEP: f32 = 18.0;
const NUDGE_FAST_STEP: f32 = 48.0;

/// Selectable optical profiles for the interactive Liquid Glass lens and seam probe.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpticalPreset {
    ClearApple,
    FrostedPanel,
    CrystalLens,
    DarkObsidian,
}

impl OpticalPreset {
    pub const ALL: [Self; 4] = [
        Self::ClearApple,
        Self::FrostedPanel,
        Self::CrystalLens,
        Self::DarkObsidian,
    ];

    #[cfg(test)]
    pub const fn index(self) -> usize {
        match self {
            Self::ClearApple => 0,
            Self::FrostedPanel => 1,
            Self::CrystalLens => 2,
            Self::DarkObsidian => 3,
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::ClearApple => "Clear Apple",
            Self::FrostedPanel => "Frosted Panel",
            Self::CrystalLens => "Crystal Lens",
            Self::DarkObsidian => "Dark Obsidian",
        }
    }

    pub const fn detail(self) -> &'static str {
        match self {
            Self::ClearApple => "IOR 1.50 · Frost 0.22 · Crisp rim",
            Self::FrostedPanel => "IOR 1.44 · Frost 0.58 · Vibrancy 1.35",
            Self::CrystalLens => "IOR 1.56 · Disp 0.28 · 28dp dome",
            Self::DarkObsidian => "IOR 1.48 · Frost 0.42 · Obsidian tint",
        }
    }

    pub const fn shortcut_label(self) -> &'static str {
        match self {
            Self::ClearApple => "1",
            Self::FrostedPanel => "2",
            Self::CrystalLens => "3",
            Self::DarkObsidian => "4",
        }
    }

    pub const fn is_dark_surface(self) -> bool {
        matches!(self, Self::DarkObsidian)
    }

    pub fn params(self) -> LiquidGlassParams {
        match self {
            Self::ClearApple => LiquidGlassParams::clear_apple(),
            Self::FrostedPanel => LiquidGlassParams::frosted_panel(),
            Self::CrystalLens => LiquidGlassParams::crystal_lens(),
            Self::DarkObsidian => LiquidGlassParams::dark_glass(),
        }
    }
}

/// Interactive hit target within the Liquid Glass canvas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitTarget {
    Lens,
    Preset(OpticalPreset),
    ReduceTransparency,
    IncreaseContrast,
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    pointer: PointerId,
    grab_offset: [f32; 2],
}

/// Resolved logical geometry for interactive hit-testing and painting.
#[derive(Debug, Clone, Copy)]
pub struct SceneLayout {
    pub lens: Rect,
    pub control_center: Rect,
    pub preset_rects: [Rect; 4],
    pub reduce_transparency: Rect,
    pub increase_contrast: Rect,
    pub contrast_strip: Rect,
    pub seam_pill: Rect,
}

impl SceneLayout {
    pub fn compute(bounds: Rect, lens_origin: [f32; 2]) -> Self {
        let w = bounds.width.max(480.0);
        let h = bounds.height.max(420.0);

        let contrast_strip = Rect::new(
            bounds.x + CANVAS_MARGIN,
            bounds.y + h - CONTRAST_STRIP_HEIGHT - 28.0,
            (w - CANVAS_MARGIN * 2.0).max(240.0),
            CONTRAST_STRIP_HEIGHT,
        );

        let seam_w = 388.0_f32.min(contrast_strip.width - 32.0).max(220.0);
        let seam_h = 60.0;
        let seam_pill = Rect::new(
            contrast_strip.x + (contrast_strip.width - seam_w) * 0.5,
            contrast_strip.y + (contrast_strip.height - seam_h) * 0.5,
            seam_w,
            seam_h,
        );

        let cc_x = bounds.x + w - CONTROL_CENTER_WIDTH - CANVAS_MARGIN;
        let cc_y = (bounds.y + 124.0)
            .min(contrast_strip.y - CONTROL_CENTER_HEIGHT - 20.0)
            .max(bounds.y + 24.0);
        let control_center = Rect::new(cc_x, cc_y, CONTROL_CENTER_WIDTH, CONTROL_CENTER_HEIGHT);

        let inner_x = control_center.x + 18.0;
        let inner_w = control_center.width - 36.0;
        let preset_top = control_center.y + 74.0;
        let preset_h = 44.0;
        let preset_gap = 7.0;
        let preset_rects = std::array::from_fn(|i| {
            Rect::new(
                inner_x,
                preset_top + i as f32 * (preset_h + preset_gap),
                inner_w,
                preset_h,
            )
        });

        let a11y_top = preset_top + 4.0 * (preset_h + preset_gap) + 28.0;
        let toggle_h = 38.0;
        let toggle_gap = 7.0;
        let reduce_transparency = Rect::new(inner_x, a11y_top, inner_w, toggle_h);
        let increase_contrast =
            Rect::new(inner_x, a11y_top + toggle_h + toggle_gap, inner_w, toggle_h);

        let lens_w = LENS_SIZE[0].min((w - 48.0).max(220.0));
        let lens_h = LENS_SIZE[1];
        let clamped_x = lens_origin[0].clamp(bounds.x + 16.0, bounds.x + w - lens_w - 16.0);
        let clamped_y = lens_origin[1].clamp(bounds.y + 16.0, bounds.y + h - lens_h - 16.0);
        let lens = Rect::new(clamped_x, clamped_y, lens_w, lens_h);

        Self {
            lens,
            control_center,
            preset_rects,
            reduce_transparency,
            increase_contrast,
            contrast_strip,
            seam_pill,
        }
    }

    pub fn hit_test(&self, point: [f32; 2]) -> Option<HitTarget> {
        // The draggable glass lens floats above everything so it can be dragged back out
        // even if placed over the Control Center.
        if rect_contains(self.lens, point) {
            return Some(HitTarget::Lens);
        }
        for (index, rect) in self.preset_rects.iter().enumerate() {
            if rect_contains(*rect, point) {
                return Some(HitTarget::Preset(OpticalPreset::ALL[index]));
            }
        }
        if rect_contains(self.reduce_transparency, point) {
            return Some(HitTarget::ReduceTransparency);
        }
        if rect_contains(self.increase_contrast, point) {
            return Some(HitTarget::IncreaseContrast);
        }
        None
    }
}

#[derive(Clone, Copy)]
struct AppIconSpec {
    glyph: &'static str,
    label: &'static str,
    top_rgb: [u8; 3],
    bottom_rgb: [u8; 3],
}

const APP_ICONS: [AppIconSpec; 10] = [
    AppIconSpec {
        glyph: "M",
        label: "Messages",
        top_rgb: [76, 232, 114],
        bottom_rgb: [24, 178, 72],
    },
    AppIconSpec {
        glyph: "S",
        label: "Safari",
        top_rgb: [56, 176, 255],
        bottom_rgb: [10, 108, 240],
    },
    AppIconSpec {
        glyph: "N",
        label: "Notes",
        top_rgb: [255, 204, 48],
        bottom_rgb: [245, 134, 12],
    },
    AppIconSpec {
        glyph: "P",
        label: "Photos",
        top_rgb: [255, 92, 138],
        bottom_rgb: [226, 38, 92],
    },
    AppIconSpec {
        glyph: "A",
        label: "Music",
        top_rgb: [255, 68, 102],
        bottom_rgb: [198, 24, 86],
    },
    AppIconSpec {
        glyph: "E",
        label: "Mail",
        top_rgb: [74, 212, 255],
        bottom_rgb: [26, 132, 236],
    },
    AppIconSpec {
        glyph: "C",
        label: "Calendar",
        top_rgb: [255, 102, 86],
        bottom_rgb: [216, 44, 42],
    },
    AppIconSpec {
        glyph: "W",
        label: "Weather",
        top_rgb: [72, 148, 255],
        bottom_rgb: [42, 72, 198],
    },
    AppIconSpec {
        glyph: "F",
        label: "Studio",
        top_rgb: [198, 102, 255],
        bottom_rgb: [120, 44, 224],
    },
    AppIconSpec {
        glyph: "T",
        label: "Terminal",
        top_rgb: [54, 62, 82],
        bottom_rgb: [22, 26, 36],
    },
];

/// Cached shaped paragraphs re-built only when scale factor or dynamic text changes.
#[derive(Default)]
struct TextBank {
    font_scope: Option<fret_render::FontScope>,
    scale_factor: f32,
    eyebrow: ShapedParagraph,
    hero_title: ShapedParagraph,
    hero_subtitle: ShapedParagraph,
    icon_glyphs: [ShapedParagraph; 10],
    icon_labels: [ShapedParagraph; 10],
    calibration_banner: ShapedParagraph,
    light_strip_label: ShapedParagraph,
    dark_strip_label: ShapedParagraph,
    cc_title: ShapedParagraph,
    cc_badge: ShapedParagraph,
    cc_section_presets: ShapedParagraph,
    cc_section_a11y: ShapedParagraph,
    preset_titles: [ShapedParagraph; 4],
    preset_details: [ShapedParagraph; 4],
    preset_keys: [ShapedParagraph; 4],
    toggle_reduce_transparency: ShapedParagraph,
    toggle_increase_contrast: ShapedParagraph,
    key_t: ShapedParagraph,
    key_c: ShapedParagraph,
    cc_footer: ShapedParagraph,
    lens_badge: ShapedParagraph,
    lens_title_text: String,
    lens_title: ShapedParagraph,
    lens_metrics_text: String,
    lens_metrics: ShapedParagraph,
    lens_pos_text: String,
    lens_pos: ShapedParagraph,
    seam_readout_text: String,
    seam_readout: ShapedParagraph,
}

struct TextSyncState {
    preset: OpticalPreset,
    params: LiquidGlassParams,
    lens_origin: [f32; 2],
    reduce_transparency: bool,
    increase_contrast: bool,
}

impl TextBank {
    fn sync(&mut self, cache: &mut TextLayoutCache, scale_factor: f32, state: TextSyncState) {
        let TextSyncState {
            preset,
            params,
            lens_origin,
            reduce_transparency,
            increase_contrast,
        } = state;
        let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let scope = cache.font_scope();
        let scale_changed =
            (self.scale_factor - scale).abs() > 1e-4 || self.font_scope != Some(scope);
        if scale_changed {
            self.font_scope = Some(scope);
            self.scale_factor = scale;
            shape_into(
                cache,
                "FRET RENDER  ·  LIQUID GLASS",
                11.0,
                FontWeight::BOLD,
                scale,
                &mut self.eyebrow,
            );
            shape_into(
                cache,
                "Liquid Glass",
                36.0,
                FontWeight::BOLD,
                scale,
                &mut self.hero_title,
            );
            shape_into(
                cache,
                "Real-time Snell refraction · RGB dispersion · 4-tap dual sampling",
                14.5,
                FontWeight::NORMAL,
                scale,
                &mut self.hero_subtitle,
            );
            for (i, icon) in APP_ICONS.iter().enumerate() {
                shape_into(
                    cache,
                    icon.glyph,
                    34.0,
                    FontWeight::BOLD,
                    scale,
                    &mut self.icon_glyphs[i],
                );
                shape_into(
                    cache,
                    icon.label,
                    11.5,
                    FontWeight::BOLD,
                    scale,
                    &mut self.icon_labels[i],
                );
            }
            shape_into(
                cache,
                "SNELL REFRACTION  ·  RGB CHROMATIC DISPERSION  ·  DRAG LENS OVER ICONS & BARS",
                11.5,
                FontWeight::BOLD,
                scale,
                &mut self.calibration_banner,
            );
            shape_into(
                cache,
                "LIGHT BACKDROP · CONTACT EDGE",
                11.5,
                FontWeight::BOLD,
                scale,
                &mut self.light_strip_label,
            );
            shape_into(
                cache,
                "DARK BACKDROP · FRESNEL RIM",
                11.5,
                FontWeight::BOLD,
                scale,
                &mut self.dark_strip_label,
            );
            shape_into(
                cache,
                "Control Center",
                18.0,
                FontWeight::BOLD,
                scale,
                &mut self.cc_title,
            );
            shape_into(
                cache,
                "OPTICS",
                10.0,
                FontWeight::BOLD,
                scale,
                &mut self.cc_badge,
            );
            shape_into(
                cache,
                "OPTICAL PRESETS",
                10.5,
                FontWeight::BOLD,
                scale,
                &mut self.cc_section_presets,
            );
            shape_into(
                cache,
                "ACCESSIBILITY",
                10.5,
                FontWeight::BOLD,
                scale,
                &mut self.cc_section_a11y,
            );
            for (i, preset_item) in OpticalPreset::ALL.iter().enumerate() {
                shape_into(
                    cache,
                    preset_item.title(),
                    13.5,
                    FontWeight::BOLD,
                    scale,
                    &mut self.preset_titles[i],
                );
                shape_into(
                    cache,
                    preset_item.detail(),
                    10.5,
                    FontWeight::NORMAL,
                    scale,
                    &mut self.preset_details[i],
                );
                shape_into(
                    cache,
                    preset_item.shortcut_label(),
                    11.0,
                    FontWeight::BOLD,
                    scale,
                    &mut self.preset_keys[i],
                );
            }
            shape_into(
                cache,
                "Reduce Transparency",
                12.5,
                FontWeight::BOLD,
                scale,
                &mut self.toggle_reduce_transparency,
            );
            shape_into(
                cache,
                "Increase Contrast",
                12.5,
                FontWeight::BOLD,
                scale,
                &mut self.toggle_increase_contrast,
            );
            shape_into(cache, "T", 10.5, FontWeight::BOLD, scale, &mut self.key_t);
            shape_into(cache, "C", 10.5, FontWeight::BOLD, scale, &mut self.key_c);
            shape_into(
                cache,
                "Arrows nudge · 1-4 presets · T/C a11y · R reset",
                11.0,
                FontWeight::NORMAL,
                scale,
                &mut self.cc_footer,
            );
            shape_into(
                cache,
                "DRAG LENS",
                10.0,
                FontWeight::BOLD,
                scale,
                &mut self.lens_badge,
            );
        }

        let title_str = preset.title();
        if scale_changed || self.lens_title_text != title_str {
            self.lens_title_text.clear();
            self.lens_title_text.push_str(title_str);
            shape_into(
                cache,
                &self.lens_title_text,
                21.0,
                FontWeight::BOLD,
                scale,
                &mut self.lens_title,
            );
        }

        let metrics_str = if reduce_transparency {
            format!(
                "Solid fallback · Contrast {}",
                if increase_contrast {
                    "High"
                } else {
                    "Standard"
                }
            )
        } else {
            format!(
                "IOR {:.2} · Frost {:.2} · Disp {:.2} · Refract {:.2}",
                params.ior,
                params.frost,
                if increase_contrast {
                    0.0
                } else {
                    params.dispersion
                },
                params.refract_strength,
            )
        };
        if scale_changed || self.lens_metrics_text != metrics_str {
            self.lens_metrics_text = metrics_str;
            shape_into(
                cache,
                &self.lens_metrics_text,
                12.5,
                FontWeight::NORMAL,
                scale,
                &mut self.lens_metrics,
            );
        }

        let pos_str = format!(
            "Pos ({}, {}) · Drag freely or Arrow keys",
            lens_origin[0].round() as i32,
            lens_origin[1].round() as i32,
        );
        if scale_changed || self.lens_pos_text != pos_str {
            self.lens_pos_text = pos_str;
            shape_into(
                cache,
                &self.lens_pos_text,
                11.0,
                FontWeight::NORMAL,
                scale,
                &mut self.lens_pos,
            );
        }

        let seam_str = format!(
            "Seam Probe · {} · Spec {:.2}{}",
            preset.title(),
            params.specular,
            if increase_contrast {
                " · High Contrast"
            } else if reduce_transparency {
                " · Solid"
            } else {
                ""
            },
        );
        if scale_changed || self.seam_readout_text != seam_str {
            self.seam_readout_text = seam_str;
            shape_into(
                cache,
                &self.seam_readout_text,
                13.0,
                FontWeight::BOLD,
                scale,
                &mut self.seam_readout,
            );
        }
    }
}

fn shape_into(
    cache: &mut TextLayoutCache,
    text: &str,
    size_px: f32,
    weight: FontWeight,
    scale_factor: f32,
    out: &mut ShapedParagraph,
) {
    let style = TextStyle::default().with(|s| {
        s.font_size = Length::Px(size_px);
        s.font_weight = weight;
    });
    cache.shape_paragraph(
        &ParagraphShapeRequest::new(text, style).with_scale_factor(scale_factor),
        out,
    );
}

/// Interactive state and draw-list emitter for the Liquid Glass flagship showcase.
pub struct LiquidGlassScene {
    pub preset: OpticalPreset,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub reduce_motion: bool,
    pub lens_origin: [f32; 2],
    viewport: Rect,
    drag: Option<DragState>,
    hover: Option<HitTarget>,
    material_id: MaterialId,
    text: TextBank,
}

impl Default for LiquidGlassScene {
    fn default() -> Self {
        Self::new()
    }
}

impl LiquidGlassScene {
    pub fn new() -> Self {
        Self {
            preset: OpticalPreset::ClearApple,
            reduce_transparency: false,
            increase_contrast: false,
            reduce_motion: false,
            lens_origin: DEFAULT_LENS_ORIGIN,
            viewport: Rect::new(0.0, 0.0, WINDOW_SIZE[0] as f32, WINDOW_SIZE[1] as f32),
            drag: None,
            hover: None,
            material_id: DEFAULT_MATERIAL_ID,
            text: TextBank::default(),
        }
    }

    #[cfg(feature = "backend-cpu")]
    pub fn material_id(&self) -> MaterialId {
        self.material_id
    }

    #[cfg(feature = "backend-wgpu")]
    pub fn set_material_id(&mut self, id: MaterialId) -> bool {
        if id != MaterialId(0) && self.material_id != id {
            self.material_id = id;
            true
        } else {
            false
        }
    }

    pub fn set_viewport(&mut self, bounds: Rect) {
        if bounds.width > 0.0 && bounds.height > 0.0 {
            self.viewport = bounds;
            let clamped = self.layout().lens;
            self.lens_origin = [clamped.x, clamped.y];
        }
    }

    pub fn set_reduce_motion(&mut self, reduced: bool) -> bool {
        if self.reduce_motion != reduced {
            self.reduce_motion = reduced;
            true
        } else {
            false
        }
    }

    pub fn layout(&self) -> SceneLayout {
        SceneLayout::compute(self.viewport, self.lens_origin)
    }

    pub fn active_lens_params(&self) -> LiquidGlassParams {
        self.preset
            .params()
            .with_reduced_transparency(self.reduce_transparency)
            .with_increased_contrast(self.increase_contrast)
            .with_reduced_motion(self.reduce_motion)
    }

    pub fn active_control_center_params(&self) -> LiquidGlassParams {
        let base = if self.preset.is_dark_surface() {
            LiquidGlassParams::dark_glass()
        } else {
            LiquidGlassParams::frosted_panel()
        };
        base.with_corner_radius(30.0)
            .with_bezel(18.0, 9.0)
            .with_reduced_transparency(self.reduce_transparency)
            .with_increased_contrast(self.increase_contrast)
            .with_reduced_motion(self.reduce_motion)
    }

    pub fn active_seam_pill_params(&self) -> LiquidGlassParams {
        self.active_lens_params()
            .with_corner_radius(30.0)
            .with_bezel(16.0, 9.0)
    }

    pub fn reset(&mut self) -> bool {
        let changed = self.preset != OpticalPreset::ClearApple
            || self.reduce_transparency
            || self.increase_contrast
            || self.lens_origin != DEFAULT_LENS_ORIGIN;
        self.preset = OpticalPreset::ClearApple;
        self.reduce_transparency = false;
        self.increase_contrast = false;
        self.lens_origin = DEFAULT_LENS_ORIGIN;
        self.drag = None;
        changed
    }

    pub fn nudge_lens(&mut self, dx: f32, dy: f32) -> bool {
        let next = [self.lens_origin[0] + dx, self.lens_origin[1] + dy];
        let clamped = SceneLayout::compute(self.viewport, next).lens;
        let final_origin = [clamped.x, clamped.y];
        if (final_origin[0] - self.lens_origin[0]).abs() > 1e-3
            || (final_origin[1] - self.lens_origin[1]).abs() > 1e-3
        {
            self.lens_origin = final_origin;
            true
        } else {
            false
        }
    }

    pub fn cursor_icon(&self) -> CursorIcon {
        if self.drag.is_some() {
            return CursorIcon::Grabbing;
        }
        match self.hover {
            Some(HitTarget::Lens) => CursorIcon::Grab,
            Some(
                HitTarget::Preset(_) | HitTarget::ReduceTransparency | HitTarget::IncreaseContrast,
            ) => CursorIcon::Pointer,
            None => CursorIcon::Default,
        }
    }

    pub fn handle_input(&mut self, event: &InputEvent) -> bool {
        match event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } => {
                let layout = self.layout();
                match layout.hit_test(*point) {
                    Some(HitTarget::Lens) => {
                        self.drag = Some(DragState {
                            pointer: *id,
                            grab_offset: [point[0] - layout.lens.x, point[1] - layout.lens.y],
                        });
                        self.hover = Some(HitTarget::Lens);
                        true
                    }
                    Some(HitTarget::Preset(preset)) => {
                        let changed = self.preset != preset;
                        self.preset = preset;
                        changed
                    }
                    Some(HitTarget::ReduceTransparency) => {
                        self.reduce_transparency = !self.reduce_transparency;
                        true
                    }
                    Some(HitTarget::IncreaseContrast) => {
                        self.increase_contrast = !self.increase_contrast;
                        true
                    }
                    None => false,
                }
            }
            InputEvent::PointerMove { id, point, .. } => {
                if let Some(drag) = self.drag
                    && drag.pointer == *id
                {
                    let target = [
                        point[0] - drag.grab_offset[0],
                        point[1] - drag.grab_offset[1],
                    ];
                    let clamped = SceneLayout::compute(self.viewport, target).lens;
                    let next = [clamped.x, clamped.y];
                    let moved = (next[0] - self.lens_origin[0]).abs() > 1e-3
                        || (next[1] - self.lens_origin[1]).abs() > 1e-3;
                    self.lens_origin = next;
                    return moved;
                }
                let next_hover = self.layout().hit_test(*point);
                if next_hover != self.hover {
                    self.hover = next_hover;
                    true
                } else {
                    false
                }
            }
            InputEvent::PointerUp { id, .. } | InputEvent::PointerCancel { id } => {
                if self.drag.is_some_and(|drag| drag.pointer == *id) {
                    self.drag = None;
                    true
                } else {
                    false
                }
            }
            InputEvent::PointerLeave { .. } => self.hover.take().is_some(),
            InputEvent::KeyDown { stroke, .. } => {
                let step = if stroke.modifiers.shift {
                    NUDGE_FAST_STEP
                } else {
                    NUDGE_STEP
                };
                match &stroke.key {
                    KeyCode::Character(ch) => match ch.as_str() {
                        "1" => self.set_preset(OpticalPreset::ClearApple),
                        "2" => self.set_preset(OpticalPreset::FrostedPanel),
                        "3" => self.set_preset(OpticalPreset::CrystalLens),
                        "4" => self.set_preset(OpticalPreset::DarkObsidian),
                        "t" | "T" => {
                            self.reduce_transparency = !self.reduce_transparency;
                            true
                        }
                        "c" | "C" => {
                            self.increase_contrast = !self.increase_contrast;
                            true
                        }
                        "r" | "R" => self.reset(),
                        _ => false,
                    },
                    KeyCode::Arrow(NavDirection::Left) => self.nudge_lens(-step, 0.0),
                    KeyCode::Arrow(NavDirection::Right) => self.nudge_lens(step, 0.0),
                    KeyCode::Arrow(NavDirection::Up) => self.nudge_lens(0.0, -step),
                    KeyCode::Arrow(NavDirection::Down) => self.nudge_lens(0.0, step),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    pub fn set_preset(&mut self, preset: OpticalPreset) -> bool {
        if self.preset != preset {
            self.preset = preset;
            true
        } else {
            false
        }
    }

    pub fn sync_text(&mut self, cache: &mut TextLayoutCache, scale_factor: f32) {
        let state = TextSyncState {
            preset: self.preset,
            params: self.active_lens_params(),
            lens_origin: self.lens_origin,
            reduce_transparency: self.reduce_transparency,
            increase_contrast: self.increase_contrast,
        };
        self.text.sync(cache, scale_factor, state);
    }

    pub fn build_draw_list(&self, bounds: Rect, opacity: f32, out: &mut DrawList) {
        let layout = SceneLayout::compute(bounds, self.lens_origin);
        let alpha = opacity.clamp(0.0, 1.0);

        if out.commands().is_empty()
            && let Some(scope) = self.text.font_scope
        {
            out.set_font_scope(scope);
        }

        out.push(DrawCmd::PushClip(ClipShape::rect(bounds)));
        self.paint_wallpaper_and_ribbons(bounds, layout, alpha, out);
        self.paint_hero_typography(bounds, alpha, out);
        self.paint_optical_stage(bounds, layout, alpha, out);
        self.paint_contrast_split_strip(layout, alpha, out);
        self.paint_control_center(layout, alpha, out);
        self.paint_draggable_lens(layout, alpha, out);
        out.push(DrawCmd::PopClip);
    }

    fn paint_wallpaper_and_ribbons(
        &self,
        bounds: Rect,
        layout: SceneLayout,
        alpha: f32,
        out: &mut DrawList,
    ) {
        let w = bounds.width;
        let h = bounds.height;

        // 1. Lush macOS 26 / iOS 26 multi-stop Oklab aurora wallpaper.
        let wallpaper_stops = [
            GradientStop {
                color: Color::from_srgb8(11, 20, 62, 255),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(26, 86, 224, 255),
                offset: 0.34,
            },
            GradientStop {
                color: Color::from_srgb8(216, 66, 134, 255),
                offset: 0.68,
            },
            GradientStop {
                color: Color::from_srgb8(255, 174, 68, 255),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            bounds,
            GradientView::Linear {
                angle: 128.0_f32.to_radians(),
                stops: &wallpaper_stops,
                color_space: GradientColorSpace::Oklab,
            },
            0.0,
            alpha,
        );

        // Soft glowing organic aurora orbs for luminous depth through frosted and clear glass.
        let cyan_orb = [
            GradientStop {
                color: Color::from_srgb8(58, 238, 228, 190),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(58, 238, 228, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x - 120.0, bounds.y - 90.0, 620.0, 560.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &cyan_orb,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        let gold_orb = [
            GradientStop {
                color: Color::from_srgb8(255, 220, 108, 220),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(255, 108, 168, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x + w - 540.0, bounds.y - 110.0, 680.0, 640.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &gold_orb,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        let violet_orb = [
            GradientStop {
                color: Color::from_srgb8(164, 72, 255, 175),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(164, 72, 255, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x + w * 0.28, bounds.y + h * 0.24, 580.0, 500.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &violet_orb,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        // 2. Soft wide atmospheric aurora ribbons across the wallpaper (keeps hero & Control Center serene).
        let silk_colors = [
            Color::from_srgb8(76, 232, 255, 76),
            Color::from_srgb8(255, 104, 158, 72),
            Color::from_srgb8(255, 212, 92, 68),
            Color::from_srgb8(178, 108, 255, 74),
            Color::from_srgb8(255, 255, 255, 64),
        ];
        out.push_transform(rotation_z_matrix(-0.28));
        for i in 0..12 {
            let rx = bounds.x - 160.0 + i as f32 * 136.0;
            push_rounded_quad(
                out,
                Rect::new(rx, bounds.y - 180.0, 54.0, h + 520.0),
                silk_colors[i % silk_colors.len()],
                26.0,
                alpha,
            );
        }
        out.push(DrawCmd::PopTransform);

        // 3. Focused vibrant diagonal color ribbons inside the optical showcase stage behind icons & lens.
        let stage_x = bounds.x + 28.0;
        let stage_w = (layout.control_center.x - 28.0 - stage_x).max(320.0);
        let stage_y = bounds.y + 114.0;
        let stage_h = (layout.contrast_strip.y - 16.0 - stage_y).max(240.0);
        let stage_rect = Rect::new(stage_x, stage_y, stage_w, stage_h);
        push_rounded_quad(
            out,
            stage_rect,
            Color::from_srgb8(10, 14, 34, 48),
            28.0,
            alpha,
        );
        out.push(DrawCmd::PushClip(ClipShape::new(
            stage_rect,
            Corners::all(28.0),
        )));
        let ribbon_colors = [
            Color::from_srgb8(255, 64, 96, 200),
            Color::from_srgb8(255, 206, 56, 200),
            Color::from_srgb8(46, 224, 152, 200),
            Color::from_srgb8(48, 154, 255, 200),
            Color::from_srgb8(180, 86, 255, 200),
            Color::from_srgb8(255, 255, 255, 210),
        ];
        out.push_transform(rotation_z_matrix(-0.30));
        for i in 0..16 {
            let rx = bounds.x - 160.0 + i as f32 * 64.0;
            push_rounded_quad(
                out,
                Rect::new(rx, bounds.y - 140.0, 22.0, h + 420.0),
                ribbon_colors[i % ribbon_colors.len()],
                9.0,
                0.70 * alpha,
            );
        }
        out.push(DrawCmd::PopTransform);
        out.push(DrawCmd::PopClip);

        // Subtle atmospheric top gradient so hero typography stays luminous and effortlessly legible.
        let vignette_stops = [
            GradientStop {
                color: Color::from_srgb8(8, 14, 38, 138),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(8, 14, 38, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x, bounds.y, w, 140.0),
            GradientView::Linear {
                angle: std::f32::consts::FRAC_PI_2,
                stops: &vignette_stops,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );
    }

    fn paint_hero_typography(&self, bounds: Rect, _alpha: f32, out: &mut DrawList) {
        let x = bounds.x + 42.0;
        let y = bounds.y + 24.0;
        emit_shadowed_text(
            &self.text.eyebrow,
            [x, y],
            Color::from_srgb8(216, 234, 255, 224),
            Color::from_srgb8(8, 12, 28, 120),
            out,
        );
        emit_shadowed_text(
            &self.text.hero_title,
            [x, y + 18.0],
            Color::WHITE,
            Color::from_srgb8(8, 12, 28, 130),
            out,
        );
        emit_shadowed_text(
            &self.text.hero_subtitle,
            [x, y + 66.0],
            Color::from_srgb8(236, 244, 255, 236),
            Color::from_srgb8(8, 12, 28, 120),
            out,
        );
    }

    fn paint_optical_stage(
        &self,
        bounds: Rect,
        layout: SceneLayout,
        alpha: f32,
        out: &mut DrawList,
    ) {
        let stage_x = bounds.x + 42.0;
        let stage_right = (layout.control_center.x - 42.0).max(stage_x + 320.0);
        let stage_w = stage_right - stage_x;

        // 5x2 glossy Apple-style squircle app icon grid.
        let cols = 5usize;
        let icon_size = 86.0_f32.min((stage_w - 64.0) / cols as f32).max(58.0);
        let gap_x = if cols > 1 {
            ((stage_w - icon_size * cols as f32) / (cols - 1) as f32).clamp(16.0, 62.0)
        } else {
            0.0
        };
        let row_pitch = icon_size + 34.0;
        let grid_top = bounds.y + 132.0;

        for (i, icon) in APP_ICONS.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let ix = stage_x + col as f32 * (icon_size + gap_x);
            let iy = grid_top + row as f32 * row_pitch;
            let tile_rect = Rect::new(ix, iy, icon_size, icon_size);
            let radius = icon_size * 0.235;

            // Soft contact shadow under each app tile.
            push_soft_shadow(out, tile_rect, radius, 88, 18.0, [0.0, 8.0], alpha);

            // Vibrant vertical squircle gradient fill.
            let [tr, tg, tb] = icon.top_rgb;
            let [br, bg, bb] = icon.bottom_rgb;
            let stops = [
                GradientStop {
                    color: Color::from_srgb8(tr, tg, tb, 255),
                    offset: 0.0,
                },
                GradientStop {
                    color: Color::from_srgb8(br, bg, bb, 255),
                    offset: 1.0,
                },
            ];
            push_squircle_gradient_quad(
                out,
                tile_rect,
                GradientView::Linear {
                    angle: std::f32::consts::FRAC_PI_2,
                    stops: &stops,
                    color_space: GradientColorSpace::Srgb,
                },
                radius,
                alpha,
            );

            // Subtle upper glossy specular sheen gradient inside the app icon.
            let sheen_stops = [
                GradientStop {
                    color: Color::from_srgb8(255, 255, 255, 72),
                    offset: 0.0,
                },
                GradientStop {
                    color: Color::from_srgb8(255, 255, 255, 0),
                    offset: 1.0,
                },
            ];
            push_gradient_quad(
                out,
                Rect::new(ix + 1.0, iy + 1.0, icon_size - 2.0, icon_size * 0.48),
                GradientView::Linear {
                    angle: std::f32::consts::FRAC_PI_2,
                    stops: &sheen_stops,
                    color_space: GradientColorSpace::Srgb,
                },
                radius - 1.0,
                alpha,
            );

            // Pixel-centered bold icon monogram.
            let glyph = &self.text.icon_glyphs[i];
            let glyph_origin = [
                ix + (icon_size - glyph.width()) * 0.5,
                iy + (icon_size - glyph.height()) * 0.5,
            ];
            emit_shadowed_text(
                glyph,
                glyph_origin,
                Color::WHITE,
                Color::from_srgb8(10, 14, 28, 105),
                out,
            );

            // Centered caption beneath each app tile.
            let label = &self.text.icon_labels[i];
            emit_shadowed_text(
                label,
                [ix + (icon_size - label.width()) * 0.5, iy + icon_size + 6.0],
                Color::from_srgb8(246, 250, 255, 240),
                Color::from_srgb8(10, 14, 28, 165),
                out,
            );
        }

        // Crisp optical stripe chart directly beneath the icon grid, with the calibration banner below it.
        let chart_y = grid_top + row_pitch * 2.0 + 10.0;
        let max_bottom = layout.contrast_strip.y - 22.0;
        if chart_y + 116.0 <= max_bottom {
            let chart_h = (max_bottom - chart_y - 44.0).clamp(64.0, 102.0);
            let chart_rect = Rect::new(stage_x, chart_y, stage_w, chart_h);
            push_soft_shadow(out, chart_rect, 16.0, 74, 20.0, [0.0, 8.0], alpha);
            push_rounded_quad(
                out,
                chart_rect,
                Color::from_srgb8(248, 250, 254, 250),
                16.0,
                alpha,
            );

            let bar_palette = [
                Color::from_srgb8(14, 16, 24, 255),
                Color::from_srgb8(255, 62, 92, 255),
                Color::from_srgb8(14, 16, 24, 255),
                Color::from_srgb8(0, 168, 255, 255),
                Color::from_srgb8(14, 16, 24, 255),
                Color::from_srgb8(42, 212, 138, 255),
                Color::from_srgb8(14, 16, 24, 255),
                Color::from_srgb8(255, 192, 42, 255),
                Color::from_srgb8(14, 16, 24, 255),
                Color::from_srgb8(178, 86, 255, 255),
            ];
            let bar_count = ((stage_w - 28.0) / 28.0).floor().max(8.0) as usize;
            let bar_pitch = (stage_w - 28.0) / bar_count as f32;
            for i in 0..bar_count {
                let bx = chart_rect.x + 14.0 + i as f32 * bar_pitch;
                push_rounded_quad(
                    out,
                    Rect::new(
                        bx,
                        chart_rect.y + 10.0,
                        (bar_pitch * 0.48).max(8.0),
                        chart_h - 20.0,
                    ),
                    bar_palette[i % bar_palette.len()],
                    4.0,
                    alpha,
                );
            }

            let banner_y = chart_rect.y + chart_rect.height + 10.0;
            let banner_rect = Rect::new(stage_x, banner_y, stage_w, 34.0);
            push_rounded_quad(
                out,
                banner_rect,
                Color::from_srgb8(14, 18, 32, 214),
                11.0,
                alpha,
            );
            let _ = self.text.calibration_banner.emit_draw_list(
                [
                    banner_rect.x + 16.0,
                    banner_rect.y
                        + (banner_rect.height - self.text.calibration_banner.height()) * 0.5,
                ],
                Color::from_srgb8(240, 246, 255, 244),
                out,
            );
        }
    }

    fn paint_contrast_split_strip(&self, layout: SceneLayout, alpha: f32, out: &mut DrawList) {
        let strip = layout.contrast_strip;
        let radius = 22.0;
        let half_w = strip.width * 0.5;

        push_soft_shadow(out, strip, radius, 92, 24.0, [0.0, 10.0], alpha);
        out.push(DrawCmd::PushClip(ClipShape::new(
            strip,
            Corners::all(radius),
        )));

        // Left luminous porcelain half.
        push_rounded_quad(
            out,
            Rect::new(strip.x, strip.y, half_w, strip.height),
            Color::from_srgb8(246, 248, 253, 255),
            0.0,
            alpha,
        );
        // Right deep obsidian half.
        push_rounded_quad(
            out,
            Rect::new(
                strip.x + half_w,
                strip.y,
                strip.width - half_w,
                strip.height,
            ),
            Color::from_srgb8(12, 15, 24, 255),
            0.0,
            alpha,
        );

        // High-contrast vibrant horizontal optical reference rails spanning the seam.
        push_rounded_quad(
            out,
            Rect::new(strip.x + 24.0, strip.y + 24.0, strip.width - 48.0, 12.0),
            Color::from_srgb8(0, 174, 255, 255),
            6.0,
            alpha,
        );
        push_rounded_quad(
            out,
            Rect::new(strip.x + 24.0, strip.y + 52.0, strip.width - 48.0, 12.0),
            Color::from_srgb8(255, 78, 128, 255),
            6.0,
            alpha,
        );

        // Crisp labels on either side of the seam.
        let _ = self.text.light_strip_label.emit_draw_list(
            [strip.x + 26.0, strip.y + strip.height - 22.0],
            Color::from_srgb8(24, 28, 42, 224),
            out,
        );
        let dark_label_x = strip.x + strip.width - self.text.dark_strip_label.width() - 26.0;
        let _ = self.text.dark_strip_label.emit_draw_list(
            [dark_label_x, strip.y + strip.height - 22.0],
            Color::from_srgb8(228, 236, 252, 228),
            out,
        );
        out.push(DrawCmd::PopClip);

        // Floating Liquid Glass seam probe straddling the exact Light / Dark boundary.
        let seam = layout.seam_pill;
        let seam_params = self.active_seam_pill_params();
        push_soft_shadow(
            out,
            seam,
            seam_params.corner_radius,
            105,
            24.0,
            [0.0, 10.0],
            alpha,
        );
        let seam_payload = seam_params.to_payload_bytes();
        out.push_material(seam, self.material_id, &seam_payload, alpha, 4);

        let seam_ink = if self.preset.is_dark_surface() {
            Color::from_srgb8(246, 249, 255, 250)
        } else if self.reduce_transparency || self.preset == OpticalPreset::FrostedPanel {
            Color::from_srgb8(16, 20, 32, 245)
        } else {
            Color::WHITE
        };
        let seam_text_origin = [
            seam.x + (seam.width - self.text.seam_readout.width()) * 0.5,
            seam.y + (seam.height - self.text.seam_readout.height()) * 0.5,
        ];
        if seam_ink == Color::WHITE {
            emit_shadowed_text(
                &self.text.seam_readout,
                seam_text_origin,
                seam_ink,
                Color::from_srgb8(10, 14, 26, 150),
                out,
            );
        } else {
            let _ = self
                .text
                .seam_readout
                .emit_draw_list(seam_text_origin, seam_ink, out);
        }
    }

    fn paint_control_center(&self, layout: SceneLayout, alpha: f32, out: &mut DrawList) {
        let cc = layout.control_center;
        let cc_params = self.active_control_center_params();
        let dark = self.preset.is_dark_surface();

        push_soft_shadow(
            out,
            cc,
            cc_params.corner_radius,
            110,
            30.0,
            [0.0, 14.0],
            alpha,
        );
        let payload = cc_params.to_payload_bytes();
        out.push_material(cc, self.material_id, &payload, alpha, 4);

        let primary_ink = if dark {
            Color::from_srgb8(246, 249, 255, 252)
        } else {
            Color::from_srgb8(18, 22, 34, 246)
        };
        let secondary_ink = if dark {
            Color::from_srgb8(196, 206, 228, 220)
        } else {
            Color::from_srgb8(42, 50, 68, 210)
        };
        let muted_ink = if dark {
            Color::from_srgb8(168, 180, 206, 200)
        } else {
            Color::from_srgb8(54, 64, 84, 190)
        };
        let row_idle_fill = if dark {
            Color::from_srgb8(255, 255, 255, 22)
        } else {
            Color::from_srgb8(255, 255, 255, 86)
        };
        let row_hover_fill = if dark {
            Color::from_srgb8(255, 255, 255, 42)
        } else {
            Color::from_srgb8(255, 255, 255, 148)
        };
        let active_fill = Color::from_srgb8(10, 132, 255, 238);

        // Header & badge.
        let _ = self
            .text
            .cc_title
            .emit_draw_list([cc.x + 20.0, cc.y + 18.0], primary_ink, out);
        let badge_rect = Rect::new(cc.x + cc.width - 78.0, cc.y + 19.0, 58.0, 22.0);
        push_rounded_quad(
            out,
            badge_rect,
            if dark {
                Color::from_srgb8(255, 255, 255, 32)
            } else {
                Color::from_srgb8(14, 22, 42, 28)
            },
            11.0,
            alpha,
        );
        let _ = self.text.cc_badge.emit_draw_list(
            [
                badge_rect.x + (badge_rect.width - self.text.cc_badge.width()) * 0.5,
                badge_rect.y + (badge_rect.height - self.text.cc_badge.height()) * 0.5,
            ],
            secondary_ink,
            out,
        );

        // Section: Optical Presets.
        let _ =
            self.text
                .cc_section_presets
                .emit_draw_list([cc.x + 20.0, cc.y + 54.0], muted_ink, out);

        for (i, preset_item) in OpticalPreset::ALL.iter().enumerate() {
            let rect = layout.preset_rects[i];
            let selected = self.preset == *preset_item;
            let hovered = self.hover == Some(HitTarget::Preset(*preset_item));
            let bg = if selected {
                active_fill
            } else if hovered {
                row_hover_fill
            } else {
                row_idle_fill
            };
            push_rounded_quad(out, rect, bg, 12.0, alpha);

            let title_col = if selected { Color::WHITE } else { primary_ink };
            let detail_col = if selected {
                Color::from_srgb8(228, 240, 255, 238)
            } else {
                secondary_ink
            };
            let _ = self.text.preset_titles[i].emit_draw_list(
                [rect.x + 13.0, rect.y + 6.0],
                title_col,
                out,
            );
            let _ = self.text.preset_details[i].emit_draw_list(
                [rect.x + 13.0, rect.y + 24.0],
                detail_col,
                out,
            );

            // Keycap shortcut badge on the right of each preset row.
            let key_rect = Rect::new(rect.x + rect.width - 32.0, rect.y + 11.0, 22.0, 22.0);
            push_rounded_quad(
                out,
                key_rect,
                if selected {
                    Color::from_srgb8(255, 255, 255, 56)
                } else if dark {
                    Color::from_srgb8(255, 255, 255, 28)
                } else {
                    Color::from_srgb8(18, 24, 42, 24)
                },
                7.0,
                alpha,
            );
            let key_p = &self.text.preset_keys[i];
            let _ = key_p.emit_draw_list(
                [
                    key_rect.x + (key_rect.width - key_p.width()) * 0.5,
                    key_rect.y + (key_rect.height - key_p.height()) * 0.5,
                ],
                if selected {
                    Color::WHITE
                } else {
                    secondary_ink
                },
                out,
            );
        }

        // Section: Accessibility toggles.
        let _ = self.text.cc_section_a11y.emit_draw_list(
            [cc.x + 20.0, layout.reduce_transparency.y - 18.0],
            muted_ink,
            out,
        );

        let toggles = [
            (
                layout.reduce_transparency,
                &self.text.toggle_reduce_transparency,
                &self.text.key_t,
                self.reduce_transparency,
                self.hover == Some(HitTarget::ReduceTransparency),
            ),
            (
                layout.increase_contrast,
                &self.text.toggle_increase_contrast,
                &self.text.key_c,
                self.increase_contrast,
                self.hover == Some(HitTarget::IncreaseContrast),
            ),
        ];

        for (rect, label, key_label, enabled, hovered) in toggles {
            push_rounded_quad(
                out,
                rect,
                if hovered {
                    row_hover_fill
                } else {
                    row_idle_fill
                },
                12.0,
                alpha,
            );
            let _ = label.emit_draw_list(
                [rect.x + 13.0, rect.y + (rect.height - label.height()) * 0.5],
                primary_ink,
                out,
            );

            // Keycap shortcut badge beside the toggle switch.
            let key_rect = Rect::new(rect.x + rect.width - 78.0, rect.y + 9.0, 20.0, 20.0);
            push_rounded_quad(
                out,
                key_rect,
                if dark {
                    Color::from_srgb8(255, 255, 255, 28)
                } else {
                    Color::from_srgb8(18, 24, 42, 24)
                },
                6.0,
                alpha,
            );
            let _ = key_label.emit_draw_list(
                [
                    key_rect.x + (key_rect.width - key_label.width()) * 0.5,
                    key_rect.y + (key_rect.height - key_label.height()) * 0.5,
                ],
                secondary_ink,
                out,
            );

            // macOS-style capsule switch.
            let track = Rect::new(rect.x + rect.width - 48.0, rect.y + 9.0, 36.0, 20.0);
            let track_color = if enabled {
                Color::from_srgb8(52, 199, 89, 255)
            } else if dark {
                Color::from_srgb8(255, 255, 255, 48)
            } else {
                Color::from_srgb8(24, 30, 46, 56)
            };
            push_rounded_quad(out, track, track_color, 10.0, alpha);
            let knob_x = if enabled {
                track.x + track.width - 18.0
            } else {
                track.x + 2.0
            };
            push_rounded_quad(
                out,
                Rect::new(knob_x, track.y + 2.0, 16.0, 16.0),
                Color::WHITE,
                8.0,
                alpha,
            );
        }

        // Compact shortcut footer.
        let _ = self.text.cc_footer.emit_draw_list(
            [cc.x + 20.0, cc.y + cc.height - 25.0],
            muted_ink,
            out,
        );
    }

    fn paint_draggable_lens(&self, layout: SceneLayout, alpha: f32, out: &mut DrawList) {
        let lens = layout.lens;
        let params = self.active_lens_params();

        // Elevated floating shadow lifts the glass lens cleanly off the wallpaper.
        let shadow_alpha = if self.drag.is_some() { 132 } else { 104 };
        let shadow_offset = if self.drag.is_some() {
            [0.0, 18.0]
        } else {
            [0.0, 12.0]
        };
        push_soft_shadow(
            out,
            lens,
            params.corner_radius,
            shadow_alpha,
            30.0,
            shadow_offset,
            alpha,
        );

        let payload = params.to_payload_bytes();
        out.push_material(lens, self.material_id, &payload, alpha, 4);

        // Adaptive foreground ink that remains legible across every optical preset and a11y mode.
        let dark_ink_mode = !self.preset.is_dark_surface()
            && (self.reduce_transparency || self.preset == OpticalPreset::FrostedPanel);

        // Top-center subtle pill grabber cue.
        let grabber_color = if dark_ink_mode {
            Color::from_srgb8(24, 30, 44, 96)
        } else {
            Color::from_srgb8(255, 255, 255, 168)
        };
        push_rounded_quad(
            out,
            Rect::new(lens.x + (lens.width - 44.0) * 0.5, lens.y + 11.0, 44.0, 4.0),
            grabber_color,
            2.0,
            alpha,
        );

        let badge_w = (self.text.lens_badge.width() + 20.0).max(74.0);
        let badge_rect = Rect::new(
            lens.x + lens.width - badge_w - 24.0,
            lens.y + 27.0,
            badge_w,
            22.0,
        );
        let badge_text_origin = [
            badge_rect.x + (badge_rect.width - self.text.lens_badge.width()) * 0.5,
            badge_rect.y + (badge_rect.height - self.text.lens_badge.height()) * 0.5,
        ];
        push_rounded_quad(
            out,
            badge_rect,
            if dark_ink_mode {
                Color::from_srgb8(18, 24, 40, 28)
            } else {
                Color::from_srgb8(255, 255, 255, 42)
            },
            11.0,
            alpha,
        );

        if dark_ink_mode {
            let _ = self.text.lens_title.emit_draw_list(
                [lens.x + 28.0, lens.y + 22.0],
                Color::from_srgb8(16, 20, 32, 248),
                out,
            );
            let _ = self.text.lens_badge.emit_draw_list(
                badge_text_origin,
                Color::from_srgb8(24, 30, 46, 220),
                out,
            );
            let _ = self.text.lens_metrics.emit_draw_list(
                [lens.x + 28.0, lens.y + 54.0],
                Color::from_srgb8(32, 38, 54, 228),
                out,
            );
            let _ = self.text.lens_pos.emit_draw_list(
                [lens.x + 28.0, lens.y + 76.0],
                Color::from_srgb8(46, 54, 72, 206),
                out,
            );
        } else {
            let shadow = Color::from_srgb8(8, 12, 26, 178);
            emit_shadowed_text(
                &self.text.lens_title,
                [lens.x + 28.0, lens.y + 22.0],
                Color::WHITE,
                shadow,
                out,
            );
            emit_shadowed_text(
                &self.text.lens_badge,
                badge_text_origin,
                Color::from_srgb8(244, 248, 255, 242),
                shadow,
                out,
            );
            emit_shadowed_text(
                &self.text.lens_metrics,
                [lens.x + 28.0, lens.y + 54.0],
                Color::from_srgb8(244, 248, 255, 242),
                shadow,
                out,
            );
            emit_shadowed_text(
                &self.text.lens_pos,
                [lens.x + 28.0, lens.y + 76.0],
                Color::from_srgb8(226, 236, 252, 226),
                shadow,
                out,
            );
        }
    }
}

fn rect_contains(rect: Rect, point: [f32; 2]) -> bool {
    point[0] >= rect.x
        && point[0] <= rect.x + rect.width
        && point[1] >= rect.y
        && point[1] <= rect.y + rect.height
}

fn rotation_z_matrix(angle_rad: f32) -> [[f32; 4]; 4] {
    let (s, c) = angle_rad.sin_cos();
    [
        [c, s, 0.0, 0.0],
        [-s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn emit_shadowed_text(
    paragraph: &ShapedParagraph,
    origin: [f32; 2],
    color: Color,
    shadow: Color,
    out: &mut DrawList,
) {
    let _ = paragraph.emit_draw_list([origin[0], origin[1] + 1.0], shadow, out);
    let _ = paragraph.emit_draw_list(origin, color, out);
}

fn push_rounded_quad(list: &mut DrawList, rect: Rect, color: Color, radius: f32, opacity: f32) {
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
    });
    list.push_quad(rect, color, BorderWidths::default(), opacity, paint);
}

fn push_gradient_quad(
    list: &mut DrawList,
    rect: Rect,
    gradient: GradientView<'_>,
    radius: f32,
    opacity: f32,
) {
    let mut dec = QuadDecorationView::default();
    dec.gradient = Some(gradient);
    let dec_id = list.push_decoration_view(dec);
    list.push_quad(
        rect,
        Color::WHITE,
        BorderWidths::default(),
        opacity,
        QuadPaint::default().with(|p| {
            p.corners = Corners::all(radius);
            p.decoration = Some(dec_id);
        }),
    );
}

fn push_squircle_gradient_quad(
    list: &mut DrawList,
    rect: Rect,
    gradient: GradientView<'_>,
    radius: f32,
    opacity: f32,
) {
    let mut dec = QuadDecorationView::default();
    dec.gradient = Some(gradient);
    let dec_id = list.push_decoration_view(dec);
    list.push_quad(
        rect,
        Color::WHITE,
        BorderWidths::all(1.0),
        opacity,
        QuadPaint::default().with(|p| {
            p.corners = Corners::all(radius);
            p.corner_smoothing = 0.6;
            p.border_color = Color::from_srgb8(255, 255, 255, 68);
            p.decoration = Some(dec_id);
        }),
    );
}

fn push_soft_shadow(
    list: &mut DrawList,
    rect: Rect,
    radius: f32,
    alpha: u8,
    blur: f32,
    offset: [f32; 2],
    opacity: f32,
) {
    let shadows = [BoxShadow::new(
        offset,
        blur,
        -2.0,
        Color::from_srgb8(8, 12, 24, alpha),
        false,
    )];
    let mut dec = QuadDecorationView::default();
    dec.shadows = &shadows;
    let dec_id = list.push_decoration_view(dec);
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
        p.corner_smoothing = 0.6;
        p.decoration = Some(dec_id);
    });
    list.push_quad(
        rect,
        Color::TRANSPARENT,
        BorderWidths::default(),
        opacity,
        paint,
    );
}
