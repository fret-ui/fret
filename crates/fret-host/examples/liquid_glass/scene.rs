//! macOS 26 Tahoe / iOS 26 Liquid Glass flagship showcase state, 2nd-order damped spring
//! physics, live `smin` liquid morphing geometry, cached typography, and draw-list composition.

use fret_core::{
    CursorIcon, InputEvent, KeyCode, NavDirection, PointerButton, PointerId,
    layout::Length,
    text::{FontWeight, ParagraphShapeRequest, ShapedParagraph, TextLayoutCache, TextStyle},
};
use fret_render::{
    BorderWidths, BoxShadow, ClipShape, Color, Corners, DrawCmd, DrawList, GradientColorSpace,
    GradientStop, GradientView, MaterialId, QuadDecorationView, QuadPaint, Rect,
    liquid_glass::{LiquidGlassCapsule, LiquidGlassMorphGroup, LiquidGlassParams},
};

pub const WINDOW_SIZE: [u32; 2] = [1160, 700];
pub const MIN_WINDOW_SIZE: [u32; 2] = [860, 560];
pub const DEFAULT_MATERIAL_ID: MaterialId = MaterialId(1);
pub const DEFAULT_MORPH_MATERIAL_ID: MaterialId = MaterialId(2);
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
pub const LIQUID_GLASS_BLUR_RADIUS: f32 = 14.0;
#[cfg(feature = "backend-wgpu")]
pub const LIQUID_GLASS_BACKDROP_PADDING: f32 = 48.0;

const LENS_SIZE: [f32; 2] = [328.0, 104.0];
const SATELLITE_SIZE: f32 = 76.0;
const MORPH_SMOOTH_K: f32 = 48.0;
const DEFAULT_LENS_ORIGIN: [f32; 2] = [122.0, 368.0];
const DEFAULT_SATELLITE_GAP: f32 = 16.0;
const CONTROL_CENTER_WIDTH: f32 = 340.0;
const CONTROL_CENTER_HEIGHT: f32 = 424.0;
const CONTRAST_STRIP_HEIGHT: f32 = 78.0;
const CANVAS_MARGIN: f32 = 36.0;
const NUDGE_STEP: f32 = 22.0;
const NUDGE_FAST_STEP: f32 = 56.0;

const SPRING_MAX_DT: f32 = 0.05;
const SPRING_SUBSTEP: f32 = 1.0 / 240.0;
const POS_SPRING_STIFFNESS: f32 = 320.0;
const POS_SPRING_DAMPING: f32 = 27.0;
const POS_SETTLE_EPS: f32 = 0.05;
const VEL_SETTLE_EPS: f32 = 0.5;
const SQUISH_SPRING_STIFFNESS: f32 = 380.0;
const SQUISH_SPRING_DAMPING: f32 = 28.0;
const SQUISH_SETTLE_EPS: f32 = 0.001;
const SQUISH_VEL_SETTLE_EPS: f32 = 0.01;

/// Second-order damped spring integrator that snaps cleanly to rest with zero idle burn.
#[derive(Debug, Clone, Copy)]
pub struct Spring1D {
    pub value: f32,
    pub velocity: f32,
    pub target: f32,
    stiffness: f32,
    damping: f32,
    pos_eps: f32,
    vel_eps: f32,
}

impl Spring1D {
    pub const fn new(
        initial: f32,
        stiffness: f32,
        damping: f32,
        pos_eps: f32,
        vel_eps: f32,
    ) -> Self {
        Self {
            value: initial,
            velocity: 0.0,
            target: initial,
            stiffness,
            damping,
            pos_eps,
            vel_eps,
        }
    }

    pub fn set_target(&mut self, target: f32, instant: bool) {
        self.target = target;
        if instant {
            self.value = target;
            self.velocity = 0.0;
        }
    }

    pub fn snap_to(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < self.pos_eps && self.velocity.abs() < self.vel_eps
    }

    /// Advances the spring by `dt` seconds. Returns `true` if `value` changed.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.is_settled() {
            let snapped = (self.value - self.target).abs() > 0.0 || self.velocity != 0.0;
            self.value = self.target;
            self.velocity = 0.0;
            return snapped;
        }
        let clamped_dt = if dt.is_finite() {
            dt.clamp(0.0, SPRING_MAX_DT)
        } else {
            0.0
        };
        if clamped_dt <= 0.0 {
            return false;
        }
        let prev = self.value;
        let mut remaining = clamped_dt;
        while remaining > 0.0 {
            let h = remaining.min(SPRING_SUBSTEP);
            let accel = -self.stiffness * (self.value - self.target) - self.damping * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
            remaining -= h;
        }
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
        }
        (self.value - prev).abs() > 1e-5
    }
}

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
            Self::ClearApple => "IOR 1.52 · Frost 0.06 · Refract 1.65",
            Self::FrostedPanel => "IOR 1.44 · Frost 0.42 · Vibrancy 1.42",
            Self::CrystalLens => "IOR 1.56 · Frost 0.02 · Refract 2.00",
            Self::DarkObsidian => "IOR 1.48 · Frost 0.16 · Smoked crystal",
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

/// Resolved logical geometry for interactive hit-testing, morphing, and painting.
#[derive(Debug, Clone, Copy)]
pub struct SceneLayout {
    pub lens: Rect,
    pub satellite: Rect,
    pub editorial_card: Rect,
    pub control_center: Rect,
    pub preset_rects: [Rect; 4],
    pub reduce_transparency: Rect,
    pub increase_contrast: Rect,
    pub contrast_strip: Rect,
    pub seam_pill: Rect,
}

impl SceneLayout {
    pub fn compute(bounds: Rect, lens_origin: [f32; 2], squish: f32) -> Self {
        let w = bounds.width.max(480.0);
        let h = bounds.height.max(420.0);

        let contrast_strip = Rect::new(
            bounds.x + CANVAS_MARGIN,
            bounds.y + h - CONTRAST_STRIP_HEIGHT - 24.0,
            (w - CANVAS_MARGIN * 2.0).max(240.0),
            CONTRAST_STRIP_HEIGHT,
        );

        let seam_w = 384.0_f32.min(contrast_strip.width - 32.0).max(220.0);
        let seam_h = 52.0;
        let seam_pill = Rect::new(
            contrast_strip.x + (contrast_strip.width - seam_w) * 0.5,
            contrast_strip.y + (contrast_strip.height - seam_h) * 0.5,
            seam_w,
            seam_h,
        );

        let cc_x = bounds.x + w - CONTROL_CENTER_WIDTH - CANVAS_MARGIN;
        let cc_y = (bounds.y + 122.0)
            .min(contrast_strip.y - CONTROL_CENTER_HEIGHT - 20.0)
            .max(bounds.y + 24.0);
        let control_center = Rect::new(cc_x, cc_y, CONTROL_CENTER_WIDTH, CONTROL_CENTER_HEIGHT);

        let stage_x = bounds.x + CANVAS_MARGIN;
        let stage_w = (control_center.x - 32.0 - stage_x).max(320.0);
        let editorial_card = Rect::new(stage_x, bounds.y + 116.0, stage_w, 148.0);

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

        let base_lens_w = LENS_SIZE[0].min((w - 48.0).max(220.0));
        let base_lens_h = LENS_SIZE[1];
        let clamped_x = lens_origin[0].clamp(bounds.x + 16.0, bounds.x + w - base_lens_w - 16.0);
        let clamped_y = lens_origin[1].clamp(bounds.y + 16.0, bounds.y + h - base_lens_h - 16.0);

        // Press-to-squish gently expands the optical footprint around the lens center (1.0 -> 1.035).
        let scale = 1.0 + 0.035 * squish.clamp(0.0, 1.25);
        let scaled_w = base_lens_w * scale;
        let scaled_h = base_lens_h * scale;
        let lens = Rect::new(
            clamped_x - (scaled_w - base_lens_w) * 0.5,
            clamped_y - (scaled_h - base_lens_h) * 0.5,
            scaled_w,
            scaled_h,
        );

        // Anchor satellite droplet sits cleanly beside the default lens origin so the initial
        // state showcases a live fused molten smin liquid bridge over the editorial card & icons.
        let sat_x = (DEFAULT_LENS_ORIGIN[0] + base_lens_w + DEFAULT_SATELLITE_GAP)
            .min(control_center.x - SATELLITE_SIZE - 26.0)
            .max(bounds.x + 24.0);
        let sat_y = (DEFAULT_LENS_ORIGIN[1] + (base_lens_h - SATELLITE_SIZE) * 0.5)
            .clamp(bounds.y + 24.0, contrast_strip.y - SATELLITE_SIZE - 24.0);
        let satellite = Rect::new(sat_x, sat_y, SATELLITE_SIZE, SATELLITE_SIZE);

        Self {
            lens,
            satellite,
            editorial_card,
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

    /// Returns whether the lens and anchor satellite droplet are currently within `smin` fusion range.
    pub fn is_morph_fused(&self) -> bool {
        let gap = capsule_edge_distance(self.lens, self.satellite);
        gap < MORPH_SMOOTH_K * 0.5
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
        top_rgb: [82, 232, 122],
        bottom_rgb: [28, 174, 78],
    },
    AppIconSpec {
        glyph: "S",
        label: "Safari",
        top_rgb: [64, 182, 255],
        bottom_rgb: [16, 112, 236],
    },
    AppIconSpec {
        glyph: "N",
        label: "Notes",
        top_rgb: [255, 206, 62],
        bottom_rgb: [238, 138, 22],
    },
    AppIconSpec {
        glyph: "P",
        label: "Photos",
        top_rgb: [255, 102, 140],
        bottom_rgb: [218, 48, 96],
    },
    AppIconSpec {
        glyph: "A",
        label: "Music",
        top_rgb: [252, 74, 106],
        bottom_rgb: [192, 28, 86],
    },
    AppIconSpec {
        glyph: "E",
        label: "Mail",
        top_rgb: [78, 206, 252],
        bottom_rgb: [28, 128, 230],
    },
    AppIconSpec {
        glyph: "C",
        label: "Calendar",
        top_rgb: [252, 108, 88],
        bottom_rgb: [208, 48, 48],
    },
    AppIconSpec {
        glyph: "W",
        label: "Weather",
        top_rgb: [74, 152, 252],
        bottom_rgb: [36, 76, 192],
    },
    AppIconSpec {
        glyph: "F",
        label: "Finder",
        top_rgb: [120, 192, 255],
        bottom_rgb: [46, 106, 226],
    },
    AppIconSpec {
        glyph: "T",
        label: "Terminal",
        top_rgb: [52, 60, 78],
        bottom_rgb: [20, 24, 34],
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
    editorial_tag: ShapedParagraph,
    editorial_heading: ShapedParagraph,
    editorial_body_1: ShapedParagraph,
    editorial_body_2: ShapedParagraph,
    editorial_spec: ShapedParagraph,
    icon_glyphs: [ShapedParagraph; 10],
    icon_labels: [ShapedParagraph; 10],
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
    lens_badge_text: String,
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
    fused: bool,
    squishing: bool,
    reduce_transparency: bool,
    increase_contrast: bool,
}

impl TextBank {
    fn sync(&mut self, cache: &mut TextLayoutCache, scale_factor: f32, state: TextSyncState) {
        let TextSyncState {
            preset,
            params,
            lens_origin,
            fused,
            squishing,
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
                "MACOS 26 TAHOE  ·  FRET RENDER",
                11.0,
                FontWeight::BOLD,
                scale,
                &mut self.eyebrow,
            );
            shape_into(
                cache,
                "Tahoe · Liquid Glass",
                34.0,
                FontWeight::BOLD,
                scale,
                &mut self.hero_title,
            );
            shape_into(
                cache,
                "Beer-Lambert crystal optics · Live smin liquid morph · Damped spring physics",
                13.5,
                FontWeight::NORMAL,
                scale,
                &mut self.hero_subtitle,
            );
            shape_into(
                cache,
                "OPTICAL SPECIMEN",
                10.0,
                FontWeight::BOLD,
                scale,
                &mut self.editorial_tag,
            );
            shape_into(
                cache,
                "Tahoe · Liquid Glass",
                24.0,
                FontWeight::BOLD,
                scale,
                &mut self.editorial_heading,
            );
            shape_into(
                cache,
                "Drag the crystal lens across typography & app icons to see meniscus refraction.",
                12.5,
                FontWeight::NORMAL,
                scale,
                &mut self.editorial_body_1,
            );
            shape_into(
                cache,
                "Pull away from the anchor droplet to stretch and snap the smin liquid bridge.",
                12.5,
                FontWeight::NORMAL,
                scale,
                &mut self.editorial_body_2,
            );
            shape_into(
                cache,
                "IOR 1.52  ·  CAUCHY RGB  ·  DUAL-ARC CHROME",
                10.5,
                FontWeight::BOLD,
                scale,
                &mut self.editorial_spec,
            );
            for (i, icon) in APP_ICONS.iter().enumerate() {
                shape_into(
                    cache,
                    icon.glyph,
                    31.0,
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
                "LIGHT BACKDROP · CONTACT EDGE",
                10.5,
                FontWeight::BOLD,
                scale,
                &mut self.light_strip_label,
            );
            shape_into(
                cache,
                "DARK BACKDROP · LIQUID CHROME",
                10.5,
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
                "Drag to morph · Press to squish · 1-4 / T / C / R",
                10.5,
                FontWeight::NORMAL,
                scale,
                &mut self.cc_footer,
            );
        }

        let badge_str = if squishing {
            "SQUISH"
        } else if fused {
            "MORPHED"
        } else {
            "DRAG LENS"
        };
        if scale_changed || self.lens_badge_text != badge_str {
            self.lens_badge_text.clear();
            self.lens_badge_text.push_str(badge_str);
            shape_into(
                cache,
                &self.lens_badge_text,
                9.5,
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
                19.5,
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
                "IOR {:.2} · Frost {:.2} · Refract {:.2}",
                params.ior, params.frost, params.refract_strength,
            )
        };
        if scale_changed || self.lens_metrics_text != metrics_str {
            self.lens_metrics_text = metrics_str;
            shape_into(
                cache,
                &self.lens_metrics_text,
                11.5,
                FontWeight::BOLD,
                scale,
                &mut self.lens_metrics,
            );
        }

        let pos_str = format!(
            "({}, {}) · {}",
            lens_origin[0].round() as i32,
            lens_origin[1].round() as i32,
            if fused {
                "Liquid bridge active"
            } else {
                "Detached droplet"
            },
        );
        if scale_changed || self.lens_pos_text != pos_str {
            self.lens_pos_text = pos_str;
            shape_into(
                cache,
                &self.lens_pos_text,
                10.5,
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
                12.5,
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

/// Interactive state and draw-list emitter for the macOS 26 Tahoe Liquid Glass showcase.
pub struct LiquidGlassScene {
    pub preset: OpticalPreset,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub reduce_motion: bool,
    pub lens_origin: [f32; 2],
    lens_spring_x: Spring1D,
    lens_spring_y: Spring1D,
    squish_spring: Spring1D,
    viewport: Rect,
    drag: Option<DragState>,
    hover: Option<HitTarget>,
    material_id: MaterialId,
    morph_material_id: MaterialId,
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
            lens_spring_x: Spring1D::new(
                DEFAULT_LENS_ORIGIN[0],
                POS_SPRING_STIFFNESS,
                POS_SPRING_DAMPING,
                POS_SETTLE_EPS,
                VEL_SETTLE_EPS,
            ),
            lens_spring_y: Spring1D::new(
                DEFAULT_LENS_ORIGIN[1],
                POS_SPRING_STIFFNESS,
                POS_SPRING_DAMPING,
                POS_SETTLE_EPS,
                VEL_SETTLE_EPS,
            ),
            squish_spring: Spring1D::new(
                0.0,
                SQUISH_SPRING_STIFFNESS,
                SQUISH_SPRING_DAMPING,
                SQUISH_SETTLE_EPS,
                SQUISH_VEL_SETTLE_EPS,
            ),
            viewport: Rect::new(0.0, 0.0, WINDOW_SIZE[0] as f32, WINDOW_SIZE[1] as f32),
            drag: None,
            hover: None,
            material_id: DEFAULT_MATERIAL_ID,
            morph_material_id: DEFAULT_MORPH_MATERIAL_ID,
            text: TextBank::default(),
        }
    }

    #[cfg(feature = "backend-cpu")]
    pub fn material_id(&self) -> MaterialId {
        self.material_id
    }

    #[cfg(feature = "backend-cpu")]
    pub fn morph_material_id(&self) -> MaterialId {
        self.morph_material_id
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

    #[cfg(feature = "backend-wgpu")]
    pub fn set_morph_material_id(&mut self, id: MaterialId) -> bool {
        if id != MaterialId(0) && self.morph_material_id != id {
            self.morph_material_id = id;
            true
        } else {
            false
        }
    }

    pub fn set_viewport(&mut self, bounds: Rect) {
        if bounds.width > 0.0 && bounds.height > 0.0 {
            self.viewport = bounds;
            let clamped = self.clamp_origin(self.lens_origin);
            self.lens_origin = clamped;
            let clamped_target =
                self.clamp_origin([self.lens_spring_x.target, self.lens_spring_y.target]);
            self.lens_spring_x.target = clamped_target[0];
            self.lens_spring_y.target = clamped_target[1];
            self.lens_spring_x.value = clamped[0];
            self.lens_spring_y.value = clamped[1];
        }
    }

    fn clamp_origin(&self, origin: [f32; 2]) -> [f32; 2] {
        let w = self.viewport.width.max(480.0);
        let h = self.viewport.height.max(420.0);
        let lens_w = LENS_SIZE[0].min((w - 48.0).max(220.0));
        let lens_h = LENS_SIZE[1];
        [
            origin[0].clamp(self.viewport.x + 16.0, self.viewport.x + w - lens_w - 16.0),
            origin[1].clamp(self.viewport.y + 16.0, self.viewport.y + h - lens_h - 16.0),
        ]
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
    pub fn set_reduce_motion(&mut self, reduced: bool) -> bool {
        if self.reduce_motion != reduced {
            self.reduce_motion = reduced;
            if reduced {
                self.snap_springs_to_targets();
            }
            true
        } else {
            false
        }
    }

    fn snap_springs_to_targets(&mut self) {
        let tx = self.lens_spring_x.target;
        let ty = self.lens_spring_y.target;
        let ts = self.squish_spring.target;
        self.lens_spring_x.snap_to(tx);
        self.lens_spring_y.snap_to(ty);
        self.squish_spring.snap_to(ts);
        self.lens_origin = [tx, ty];
    }

    /// Advances the 2nd-order damped position and press-to-squish springs.
    /// Returns `true` if any spring moved during this step.
    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
    pub fn step_springs(&mut self, dt_seconds: f32) -> bool {
        if self.reduce_motion {
            let was_active = self.has_active_springs();
            if was_active {
                self.snap_springs_to_targets();
            }
            return was_active;
        }
        let mx = self.lens_spring_x.step(dt_seconds);
        let my = self.lens_spring_y.step(dt_seconds);
        let ms = self.squish_spring.step(dt_seconds);
        self.lens_origin = [self.lens_spring_x.value, self.lens_spring_y.value];
        mx || my || ms
    }

    /// Returns `true` while any damped spring is still in motion (zero idle burn once `false`).
    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
    pub fn has_active_springs(&self) -> bool {
        !self.lens_spring_x.is_settled()
            || !self.lens_spring_y.is_settled()
            || !self.squish_spring.is_settled()
    }

    pub fn squish_factor(&self) -> f32 {
        self.squish_spring.value.clamp(0.0, 1.25)
    }

    pub fn layout(&self) -> SceneLayout {
        SceneLayout::compute(self.viewport, self.lens_origin, self.squish_factor())
    }

    /// Builds the live 2-capsule smooth-minimum morph group combining the draggable lens
    /// and the anchor satellite droplet.
    pub fn active_morph_group(&self) -> LiquidGlassMorphGroup {
        let layout = self.layout();
        Self::morph_group_for_layout(layout)
    }

    fn morph_group_for_layout(layout: SceneLayout) -> LiquidGlassMorphGroup {
        let lens_r = layout.lens.height * 0.5;
        let sat_r = layout.satellite.height * 0.5;
        LiquidGlassMorphGroup::new(MORPH_SMOOTH_K)
            .with_capsule(LiquidGlassCapsule::new(layout.lens, lens_r, 2.0))
            .with_capsule(LiquidGlassCapsule::new(layout.satellite, sat_r, 2.0))
    }

    pub fn active_lens_params(&self) -> LiquidGlassParams {
        let squish = self.squish_factor();
        let base = self.preset.params();
        let mut params = base
            .with_corner_radius(self.layout().lens.height * 0.5)
            .with_bezel(
                base.bezel_width,
                (base.bezel_height * (1.0 - 0.18 * squish)).max(4.0),
            )
            .with_refract_strength((base.refract_strength + 0.18 * squish).min(4.0))
            .with_reduced_transparency(self.reduce_transparency)
            .with_increased_contrast(self.increase_contrast)
            .with_reduced_motion(self.reduce_motion);
        params.ior = (base.ior + 0.06 * squish).min(2.5);
        params.corner_exponent = 2.0;
        params
    }

    pub fn active_control_center_params(&self) -> LiquidGlassParams {
        let base = if self.preset.is_dark_surface() {
            LiquidGlassParams::dark_glass()
        } else {
            LiquidGlassParams::frosted_panel()
        };
        base.with_corner_radius(30.0)
            .with_bezel(20.0, 10.5)
            .with_reduced_transparency(self.reduce_transparency)
            .with_increased_contrast(self.increase_contrast)
            .with_reduced_motion(self.reduce_motion)
    }

    pub fn active_seam_pill_params(&self) -> LiquidGlassParams {
        self.preset
            .params()
            .with_corner_radius(26.0)
            .with_bezel(18.0, 10.0)
            .with_reduced_transparency(self.reduce_transparency)
            .with_increased_contrast(self.increase_contrast)
            .with_reduced_motion(self.reduce_motion)
    }

    pub fn reset(&mut self) -> bool {
        let target = self.clamp_origin(DEFAULT_LENS_ORIGIN);
        let changed = self.preset != OpticalPreset::ClearApple
            || self.reduce_transparency
            || self.increase_contrast
            || (self.lens_spring_x.target - target[0]).abs() > 1e-3
            || (self.lens_spring_y.target - target[1]).abs() > 1e-3
            || (self.lens_origin[0] - target[0]).abs() > 1e-3
            || (self.lens_origin[1] - target[1]).abs() > 1e-3
            || self.squish_spring.target > 0.0;
        self.preset = OpticalPreset::ClearApple;
        self.reduce_transparency = false;
        self.increase_contrast = false;
        self.lens_spring_x.set_target(target[0], self.reduce_motion);
        self.lens_spring_y.set_target(target[1], self.reduce_motion);
        self.squish_spring.set_target(0.0, self.reduce_motion);
        if self.reduce_motion {
            self.lens_origin = target;
        }
        self.drag = None;
        changed
    }

    pub fn nudge_lens(&mut self, dx: f32, dy: f32) -> bool {
        let current_target = [self.lens_spring_x.target, self.lens_spring_y.target];
        let clamped = self.clamp_origin([current_target[0] + dx, current_target[1] + dy]);
        if (clamped[0] - current_target[0]).abs() > 1e-3
            || (clamped[1] - current_target[1]).abs() > 1e-3
        {
            self.lens_spring_x
                .set_target(clamped[0], self.reduce_motion);
            self.lens_spring_y
                .set_target(clamped[1], self.reduce_motion);
            if self.reduce_motion {
                self.lens_origin = clamped;
            }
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
                            grab_offset: [
                                point[0] - self.lens_origin[0],
                                point[1] - self.lens_origin[1],
                            ],
                        });
                        self.hover = Some(HitTarget::Lens);
                        self.squish_spring.set_target(1.0, self.reduce_motion);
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
                    let target = self.clamp_origin([
                        point[0] - drag.grab_offset[0],
                        point[1] - drag.grab_offset[1],
                    ]);
                    let moved = (target[0] - self.lens_spring_x.target).abs() > 1e-3
                        || (target[1] - self.lens_spring_y.target).abs() > 1e-3;
                    self.lens_spring_x.set_target(target[0], self.reduce_motion);
                    self.lens_spring_y.set_target(target[1], self.reduce_motion);
                    if self.reduce_motion {
                        self.lens_origin = target;
                    }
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
                    self.squish_spring.set_target(0.0, self.reduce_motion);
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
        let layout = self.layout();
        let state = TextSyncState {
            preset: self.preset,
            params: self.active_lens_params(),
            lens_origin: self.lens_origin,
            fused: layout.is_morph_fused(),
            squishing: self.drag.is_some() || self.squish_factor() > 0.15,
            reduce_transparency: self.reduce_transparency,
            increase_contrast: self.increase_contrast,
        };
        self.text.sync(cache, scale_factor, state);
    }

    pub fn build_draw_list(&self, bounds: Rect, opacity: f32, out: &mut DrawList) {
        let layout = SceneLayout::compute(bounds, self.lens_origin, self.squish_factor());
        let alpha = opacity.clamp(0.0, 1.0);

        if out.commands().is_empty()
            && let Some(scope) = self.text.font_scope
        {
            out.set_font_scope(scope);
        }

        out.push(DrawCmd::PushClip(ClipShape::rect(bounds)));
        self.paint_tahoe_wallpaper(bounds, alpha, out);
        self.paint_hero_typography(bounds, out);
        self.paint_editorial_card_and_icons(bounds, layout, alpha, out);
        self.paint_contrast_split_strip(layout, alpha, out);
        self.paint_control_center(layout, alpha, out);
        self.paint_morphing_lens_and_droplet(layout, alpha, out);
        out.push(DrawCmd::PopClip);
    }

    /// Authentic macOS 26 Tahoe scenic alpine-lake aurora mesh-gradient wallpaper with
    /// layered horizon silhouettes and soft luminous bokeh orbs (zero harsh TV color bars).
    fn paint_tahoe_wallpaper(&self, bounds: Rect, alpha: f32, out: &mut DrawList) {
        let w = bounds.width;
        let h = bounds.height;

        // 1. Deep luminous sky-to-lake Oklab aurora gradient.
        let sky_stops = [
            GradientStop {
                color: Color::from_srgb8(10, 22, 58, 255),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(18, 66, 138, 255),
                offset: 0.30,
            },
            GradientStop {
                color: Color::from_srgb8(26, 132, 162, 255),
                offset: 0.56,
            },
            GradientStop {
                color: Color::from_srgb8(218, 104, 108, 255),
                offset: 0.80,
            },
            GradientStop {
                color: Color::from_srgb8(248, 190, 110, 255),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            bounds,
            GradientView::Linear {
                angle: 146.0_f32.to_radians(),
                stops: &sky_stops,
                color_space: GradientColorSpace::Oklab,
            },
            0.0,
            alpha,
        );

        // 2. Mesh-gradient atmospheric aurora blooms (teal lagoon, warm coral dusk, champagne sun).
        let teal_bloom = [
            GradientStop {
                color: Color::from_srgb8(54, 226, 218, 178),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(34, 162, 206, 68),
                offset: 0.52,
            },
            GradientStop {
                color: Color::from_srgb8(20, 110, 170, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x - 140.0, bounds.y - 110.0, 740.0, 620.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &teal_bloom,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        let gold_bloom = [
            GradientStop {
                color: Color::from_srgb8(255, 224, 138, 215),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(248, 134, 122, 108),
                offset: 0.48,
            },
            GradientStop {
                color: Color::from_srgb8(224, 90, 138, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x + w * 0.42, bounds.y - 120.0, 780.0, 680.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &gold_bloom,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        let coral_bloom = [
            GradientStop {
                color: Color::from_srgb8(252, 118, 124, 168),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(178, 86, 206, 56),
                offset: 0.55,
            },
            GradientStop {
                color: Color::from_srgb8(110, 64, 198, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x + w * 0.10, bounds.y + h * 0.30, 680.0, 560.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &coral_bloom,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        // 3. Organic layered alpine & coastal lake horizon curves for authentic scenic depth.
        let far_ridge_stops = [
            GradientStop {
                color: Color::from_srgb8(16, 42, 98, 178),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(12, 26, 68, 220),
                offset: 1.0,
            },
        ];
        out.push_transform(rotation_z_matrix(-0.085));
        push_gradient_quad(
            out,
            Rect::new(bounds.x - 160.0, bounds.y + h * 0.56, w + 420.0, h * 0.62),
            GradientView::Linear {
                angle: std::f32::consts::FRAC_PI_2,
                stops: &far_ridge_stops,
                color_space: GradientColorSpace::Oklab,
            },
            240.0,
            alpha,
        );
        out.push(DrawCmd::PopTransform);

        let lake_sweep_stops = [
            GradientStop {
                color: Color::from_srgb8(30, 114, 146, 152),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(14, 38, 86, 214),
                offset: 0.55,
            },
            GradientStop {
                color: Color::from_srgb8(10, 20, 50, 240),
                offset: 1.0,
            },
        ];
        out.push_transform(rotation_z_matrix(0.065));
        push_gradient_quad(
            out,
            Rect::new(bounds.x - 120.0, bounds.y + h * 0.54, w + 380.0, h * 0.64),
            GradientView::Linear {
                angle: std::f32::consts::FRAC_PI_2,
                stops: &lake_sweep_stops,
                color_space: GradientColorSpace::Oklab,
            },
            260.0,
            alpha,
        );
        out.push(DrawCmd::PopTransform);

        // Luminous warm horizon glint ribbon across the alpine water transition.
        let horizon_glint = [
            GradientStop {
                color: Color::from_srgb8(255, 228, 166, 0),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(255, 224, 164, 120),
                offset: 0.5,
            },
            GradientStop {
                color: Color::from_srgb8(255, 228, 166, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x, bounds.y + h * 0.44, w, 128.0),
            GradientView::Linear {
                angle: std::f32::consts::FRAC_PI_2,
                stops: &horizon_glint,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        // 4. Soft luminous scenic bokeh orbs (organic light reflections for curved bezel refraction).
        let bokeh_specs: [(f32, f32, f32, [u8; 4]); 6] = [
            (0.18, 0.42, 170.0, [130, 248, 242, 108]),
            (0.45, 0.46, 210.0, [255, 222, 152, 118]),
            (0.62, 0.30, 150.0, [255, 166, 178, 104]),
            (0.32, 0.68, 190.0, [96, 198, 255, 96]),
            (0.84, 0.62, 340.0, [255, 216, 158, 148]),
            (0.78, 0.72, 300.0, [164, 218, 246, 116]),
        ];
        for (fx, fy, size, rgba) in bokeh_specs {
            let stops = [
                GradientStop {
                    color: Color::from_srgb8(rgba[0], rgba[1], rgba[2], rgba[3]),
                    offset: 0.0,
                },
                GradientStop {
                    color: Color::from_srgb8(rgba[0], rgba[1], rgba[2], rgba[3] / 3),
                    offset: 0.58,
                },
                GradientStop {
                    color: Color::from_srgb8(rgba[0], rgba[1], rgba[2], 0),
                    offset: 1.0,
                },
            ];
            push_gradient_quad(
                out,
                Rect::new(
                    bounds.x + w * fx - size * 0.5,
                    bounds.y + h * fy - size * 0.5,
                    size,
                    size,
                ),
                GradientView::Radial {
                    center: [0.5, 0.5],
                    radius: [0.5, 0.5],
                    stops: &stops,
                    color_space: GradientColorSpace::Srgb,
                },
                0.0,
                alpha,
            );
        }

        // 5. Subtle atmospheric top vignette for effortless hero typography legibility.
        let vignette_stops = [
            GradientStop {
                color: Color::from_srgb8(8, 16, 42, 132),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(8, 16, 42, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(bounds.x, bounds.y, w, 132.0),
            GradientView::Linear {
                angle: std::f32::consts::FRAC_PI_2,
                stops: &vignette_stops,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );
    }

    fn paint_hero_typography(&self, bounds: Rect, out: &mut DrawList) {
        let x = bounds.x + 40.0;
        let y = bounds.y + 22.0;
        emit_soft_shadowed_text(
            &self.text.eyebrow,
            [x, y],
            Color::from_srgb8(216, 236, 255, 228),
            out,
        );
        emit_soft_shadowed_text(&self.text.hero_title, [x, y + 17.0], Color::WHITE, out);
        emit_soft_shadowed_text(
            &self.text.hero_subtitle,
            [x, y + 63.0],
            Color::from_srgb8(236, 244, 255, 236),
            out,
        );
    }

    fn paint_editorial_card_and_icons(
        &self,
        _bounds: Rect,
        layout: SceneLayout,
        alpha: f32,
        out: &mut DrawList,
    ) {
        let card = layout.editorial_card;
        let card_radius = 24.0;

        // 1. Refined Editorial Typography Card ("Tahoe · Liquid Glass") with crisp contrast
        //    and concentric optical artwork (gives authentic crisp edges under curved glass).
        push_soft_shadow(out, card, card_radius, 96, 26.0, [0.0, 12.0], alpha);
        out.push(DrawCmd::PushClip(ClipShape::new(
            card,
            Corners::all(card_radius),
        )));

        let card_stops = [
            GradientStop {
                color: Color::from_srgb8(14, 22, 44, 236),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(22, 40, 74, 228),
                offset: 0.58,
            },
            GradientStop {
                color: Color::from_srgb8(36, 62, 102, 222),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            card,
            GradientView::Linear {
                angle: 122.0_f32.to_radians(),
                stops: &card_stops,
                color_space: GradientColorSpace::Oklab,
            },
            0.0,
            alpha,
        );

        // Soft warm sunset glow & concentric optical rings on the right side of the editorial card.
        let artwork_cx = card.x + card.width - 98.0;
        let artwork_cy = card.y + card.height * 0.5;
        let orb_stops = [
            GradientStop {
                color: Color::from_srgb8(255, 206, 124, 195),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(242, 104, 134, 118),
                offset: 0.45,
            },
            GradientStop {
                color: Color::from_srgb8(54, 198, 228, 0),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(artwork_cx - 110.0, artwork_cy - 110.0, 220.0, 220.0),
            GradientView::Radial {
                center: [0.5, 0.5],
                radius: [0.5, 0.5],
                stops: &orb_stops,
                color_space: GradientColorSpace::Srgb,
            },
            0.0,
            alpha,
        );

        // Crisp concentric optical lens rings (refined dark/ivory geometry that bends vividly
        // when the crystal glass lens glides across the card!).
        for (diam, stroke_alpha) in [(132.0_f32, 62_u8), (94.0, 96), (56.0, 148)] {
            let ring_rect = Rect::new(artwork_cx - diam * 0.5, artwork_cy - diam * 0.5, diam, diam);
            let paint = QuadPaint::default().with(|p| {
                p.corners = Corners::all(diam * 0.5);
                p.border_color = Color::from_srgb8(248, 250, 255, stroke_alpha);
            });
            out.push_quad(
                ring_rect,
                Color::TRANSPARENT,
                BorderWidths::all(1.5),
                alpha,
                paint,
            );
        }

        // Subtle luminous ivory accent bar along the left edge of the editorial text column.
        let accent_stops = [
            GradientStop {
                color: Color::from_srgb8(88, 232, 232, 255),
                offset: 0.0,
            },
            GradientStop {
                color: Color::from_srgb8(255, 184, 110, 255),
                offset: 1.0,
            },
        ];
        push_gradient_quad(
            out,
            Rect::new(card.x + 24.0, card.y + 24.0, 3.5, card.height - 48.0),
            GradientView::Linear {
                angle: std::f32::consts::FRAC_PI_2,
                stops: &accent_stops,
                color_space: GradientColorSpace::Srgb,
            },
            2.0,
            alpha,
        );

        let tx = card.x + 40.0;
        let _ = self.text.editorial_tag.emit_draw_list(
            [tx, card.y + 22.0],
            Color::from_srgb8(134, 224, 246, 235),
            out,
        );
        let _ = self.text.editorial_heading.emit_draw_list(
            [tx, card.y + 39.0],
            Color::from_srgb8(250, 252, 255, 252),
            out,
        );
        let _ = self.text.editorial_body_1.emit_draw_list(
            [tx, card.y + 74.0],
            Color::from_srgb8(216, 228, 246, 232),
            out,
        );
        let _ = self.text.editorial_body_2.emit_draw_list(
            [tx, card.y + 94.0],
            Color::from_srgb8(198, 214, 238, 218),
            out,
        );
        let _ = self.text.editorial_spec.emit_draw_list(
            [tx, card.y + 122.0],
            Color::from_srgb8(255, 208, 134, 230),
            out,
        );
        out.push(DrawCmd::PopClip);

        // Crisp subtle top/inner border around the editorial card.
        let card_border = QuadPaint::default().with(|p| {
            p.corners = Corners::all(card_radius);
            p.corner_smoothing = 0.6;
            p.border_color = Color::from_srgb8(255, 255, 255, 52);
        });
        out.push_quad(
            card,
            Color::TRANSPARENT,
            BorderWidths::all(1.0),
            alpha,
            card_border,
        );

        // 2. Crisp macOS-style 5x2 squircle app icon grid floating cleanly over the Tahoe wallpaper.
        let stage_x = card.x + 8.0;
        let stage_w = (card.width - 16.0).max(300.0);
        let cols = 5usize;
        let max_grid_h =
            (layout.contrast_strip.y - 24.0 - (card.y + card.height + 24.0)).max(160.0);
        let icon_size = 76.0_f32
            .min((stage_w - 64.0) / cols as f32)
            .min((max_grid_h - 62.0) * 0.5)
            .max(54.0);
        let gap_x = if cols > 1 {
            ((stage_w - icon_size * cols as f32) / (cols - 1) as f32).clamp(16.0, 76.0)
        } else {
            0.0
        };
        let row_pitch = icon_size + 46.0;
        let grid_top = card.y + card.height + 16.0;

        for (i, icon) in APP_ICONS.iter().enumerate() {
            let col = i % cols;
            let row = i / cols;
            let ix = stage_x + col as f32 * (icon_size + gap_x);
            let iy = grid_top + row as f32 * row_pitch;
            let tile_rect = Rect::new(ix, iy, icon_size, icon_size);
            let radius = icon_size * 0.235;

            push_soft_shadow(out, tile_rect, radius, 92, 18.0, [0.0, 8.0], alpha);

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
                    color: Color::from_srgb8(255, 255, 255, 76),
                    offset: 0.0,
                },
                GradientStop {
                    color: Color::from_srgb8(255, 255, 255, 0),
                    offset: 1.0,
                },
            ];
            push_gradient_quad(
                out,
                Rect::new(ix + 1.0, iy + 1.0, icon_size - 2.0, icon_size * 0.46),
                GradientView::Linear {
                    angle: std::f32::consts::FRAC_PI_2,
                    stops: &sheen_stops,
                    color_space: GradientColorSpace::Srgb,
                },
                (radius - 1.0).max(0.0),
                alpha,
            );

            // Pixel-centered bold icon monogram.
            let glyph = &self.text.icon_glyphs[i];
            let glyph_origin = [
                ix + (icon_size - glyph.width()) * 0.5,
                iy + (icon_size - glyph.height()) * 0.5,
            ];
            emit_soft_shadowed_text(glyph, glyph_origin, Color::WHITE, out);

            // Centered caption beneath each app tile.
            let label = &self.text.icon_labels[i];
            emit_soft_shadowed_text(
                label,
                [ix + (icon_size - label.width()) * 0.5, iy + icon_size + 6.0],
                Color::from_srgb8(246, 250, 255, 244),
                out,
            );
        }
    }

    fn paint_contrast_split_strip(&self, layout: SceneLayout, alpha: f32, out: &mut DrawList) {
        let strip = layout.contrast_strip;
        let radius = 20.0;
        let half_w = strip.width * 0.5;

        push_soft_shadow(out, strip, radius, 88, 22.0, [0.0, 9.0], alpha);
        out.push(DrawCmd::PushClip(ClipShape::new(
            strip,
            Corners::all(radius),
        )));

        // Left clean porcelain half.
        push_rounded_quad(
            out,
            Rect::new(strip.x, strip.y, half_w, strip.height),
            Color::from_srgb8(246, 248, 253, 248),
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
            Color::from_srgb8(13, 16, 26, 248),
            0.0,
            alpha,
        );

        // Refined subtle optical calibration hairlines spanning the exact light/dark seam.
        push_rounded_quad(
            out,
            Rect::new(strip.x + 28.0, strip.y + 24.0, strip.width - 56.0, 4.0),
            Color::from_srgb8(42, 168, 228, 210),
            2.0,
            alpha,
        );
        push_rounded_quad(
            out,
            Rect::new(strip.x + 28.0, strip.y + 44.0, strip.width - 56.0, 4.0),
            Color::from_srgb8(236, 108, 134, 210),
            2.0,
            alpha,
        );

        let _ = self.text.light_strip_label.emit_draw_list(
            [strip.x + 26.0, strip.y + strip.height - 21.0],
            Color::from_srgb8(28, 34, 50, 214),
            out,
        );
        let dark_label_x = strip.x + strip.width - self.text.dark_strip_label.width() - 26.0;
        let _ = self.text.dark_strip_label.emit_draw_list(
            [dark_label_x, strip.y + strip.height - 21.0],
            Color::from_srgb8(224, 234, 250, 220),
            out,
        );
        out.push(DrawCmd::PopClip);

        // Floating Liquid Glass seam probe straddling the exact Light / Dark boundary.
        let seam = layout.seam_pill;
        let seam_params = self.active_seam_pill_params();
        let seam_payload = seam_params.to_payload_bytes();
        out.push_material(seam, self.material_id, &seam_payload, alpha, 4);

        let seam_text_origin = [
            seam.x + (seam.width - self.text.seam_readout.width()) * 0.5,
            seam.y + (seam.height - self.text.seam_readout.height()) * 0.5,
        ];
        if !self.preset.is_dark_surface()
            && (self.reduce_transparency || self.preset == OpticalPreset::FrostedPanel)
        {
            let _ = self.text.seam_readout.emit_draw_list(
                seam_text_origin,
                Color::from_srgb8(16, 20, 32, 246),
                out,
            );
        } else {
            // Subtle smoked-glass readability pill behind the readout so crystal-clear presets
            // keep 7:1+ text contrast over both the pure porcelain-white and obsidian halves.
            if !self.preset.is_dark_surface() {
                let scrim_w = (self.text.seam_readout.width() + 26.0).min(seam.width - 28.0);
                let scrim_h = 26.0;
                let scrim_rect = Rect::new(
                    seam.x + (seam.width - scrim_w) * 0.5,
                    seam.y + (seam.height - scrim_h) * 0.5,
                    scrim_w,
                    scrim_h,
                );
                push_rounded_quad(
                    out,
                    scrim_rect,
                    Color::from_srgb8(12, 16, 28, 138),
                    scrim_h * 0.5,
                    alpha,
                );
            }
            emit_soft_shadowed_text(&self.text.seam_readout, seam_text_origin, Color::WHITE, out);
        }
    }

    fn paint_control_center(&self, layout: SceneLayout, alpha: f32, out: &mut DrawList) {
        let cc = layout.control_center;
        let cc_params = self.active_control_center_params();
        let dark = self.preset.is_dark_surface();

        let payload = cc_params.to_payload_bytes();
        out.push_material(cc, self.material_id, &payload, alpha, 4);

        let primary_ink = if dark {
            Color::from_srgb8(248, 250, 255, 252)
        } else {
            Color::from_srgb8(14, 18, 30, 250)
        };
        let secondary_ink = if dark {
            Color::from_srgb8(206, 216, 236, 228)
        } else {
            Color::from_srgb8(30, 38, 56, 232)
        };
        let muted_ink = if dark {
            Color::from_srgb8(192, 204, 228, 224)
        } else {
            Color::from_srgb8(24, 30, 46, 224)
        };
        let row_idle_fill = if dark {
            Color::from_srgb8(255, 255, 255, 24)
        } else {
            Color::from_srgb8(255, 255, 255, 118)
        };
        let row_hover_fill = if dark {
            Color::from_srgb8(255, 255, 255, 44)
        } else {
            Color::from_srgb8(255, 255, 255, 174)
        };
        let active_fill = Color::from_srgb8(10, 132, 255, 238);

        // Header & badge.
        if dark {
            emit_soft_shadowed_text(
                &self.text.cc_title,
                [cc.x + 20.0, cc.y + 18.0],
                primary_ink,
                out,
            );
        } else {
            let _ = self
                .text
                .cc_title
                .emit_draw_list([cc.x + 20.0, cc.y + 18.0], primary_ink, out);
        }
        let badge_rect = Rect::new(cc.x + cc.width - 78.0, cc.y + 19.0, 58.0, 22.0);
        push_rounded_quad(
            out,
            badge_rect,
            if dark {
                Color::from_srgb8(255, 255, 255, 34)
            } else {
                Color::from_srgb8(255, 255, 255, 132)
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
                Color::from_srgb8(228, 240, 255, 242)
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

        // Compact shortcut footer inside a subtle frosted pill for guaranteed contrast.
        let footer_rect = Rect::new(cc.x + 18.0, cc.y + cc.height - 32.0, cc.width - 36.0, 22.0);
        push_rounded_quad(
            out,
            footer_rect,
            if dark {
                Color::from_srgb8(255, 255, 255, 18)
            } else {
                Color::from_srgb8(255, 255, 255, 96)
            },
            11.0,
            alpha,
        );
        let _ = self.text.cc_footer.emit_draw_list(
            [
                footer_rect.x + (footer_rect.width - self.text.cc_footer.width()) * 0.5,
                footer_rect.y + (footer_rect.height - self.text.cc_footer.height()) * 0.5,
            ],
            muted_ink,
            out,
        );
    }

    /// Renders the Draggable Liquid Glass Lens + Anchor Satellite Droplet as one live
    /// `LIQUID_GLASS_MORPH_MATERIAL` body so dragging near/away stretches and snaps a true
    /// refractive liquid bridge!
    fn paint_morphing_lens_and_droplet(&self, layout: SceneLayout, alpha: f32, out: &mut DrawList) {
        let lens = layout.lens;
        let sat = layout.satellite;
        let params = self.active_lens_params();
        let morph_group = Self::morph_group_for_layout(layout);
        let morph_bounds = morph_group.bounding_rect().unwrap_or(lens);

        let payload = params.to_payload_bytes();
        out.push_material(morph_bounds, self.morph_material_id, &payload, alpha, 4);

        let dark_ink_mode = !self.preset.is_dark_surface()
            && (self.reduce_transparency || self.preset == OpticalPreset::FrostedPanel);

        // Subtle pill grabber cue centered at the top of the draggable lens.
        let grabber_color = if dark_ink_mode {
            Color::from_srgb8(22, 28, 42, 104)
        } else {
            Color::from_srgb8(255, 255, 255, 180)
        };
        push_rounded_quad(
            out,
            Rect::new(lens.x + (lens.width - 38.0) * 0.5, lens.y + 9.0, 38.0, 3.5),
            grabber_color,
            2.0,
            alpha,
        );

        let badge_w = (self.text.lens_badge.width() + 18.0).max(66.0);
        let badge_rect = Rect::new(
            lens.x + lens.width - badge_w - 26.0,
            lens.y + 20.0,
            badge_w,
            20.0,
        );
        let badge_text_origin = [
            badge_rect.x + (badge_rect.width - self.text.lens_badge.width()) * 0.5,
            badge_rect.y + (badge_rect.height - self.text.lens_badge.height()) * 0.5,
        ];
        push_rounded_quad(
            out,
            badge_rect,
            if dark_ink_mode {
                Color::from_srgb8(18, 24, 40, 32)
            } else {
                Color::from_srgb8(10, 16, 32, 72)
            },
            10.0,
            alpha,
        );

        if dark_ink_mode {
            let _ = self.text.lens_title.emit_draw_list(
                [lens.x + 28.0, lens.y + 18.0],
                Color::from_srgb8(14, 18, 30, 248),
                out,
            );
            let _ = self.text.lens_badge.emit_draw_list(
                badge_text_origin,
                Color::from_srgb8(22, 28, 44, 224),
                out,
            );
            let _ = self.text.lens_metrics.emit_draw_list(
                [lens.x + 28.0, lens.y + 48.0],
                Color::from_srgb8(26, 34, 52, 232),
                out,
            );
            let _ = self.text.lens_pos.emit_draw_list(
                [lens.x + 28.0, lens.y + 68.0],
                Color::from_srgb8(42, 50, 70, 212),
                out,
            );
        } else {
            emit_soft_shadowed_text(
                &self.text.lens_title,
                [lens.x + 28.0, lens.y + 18.0],
                Color::WHITE,
                out,
            );
            emit_soft_shadowed_text(
                &self.text.lens_badge,
                badge_text_origin,
                Color::from_srgb8(244, 248, 255, 246),
                out,
            );
            emit_soft_shadowed_text(
                &self.text.lens_metrics,
                [lens.x + 28.0, lens.y + 48.0],
                Color::from_srgb8(246, 250, 255, 246),
                out,
            );
            emit_soft_shadowed_text(
                &self.text.lens_pos,
                [lens.x + 28.0, lens.y + 68.0],
                Color::from_srgb8(232, 242, 255, 234),
                out,
            );
        }

        // Apple Dynamic Island-style crisp live audio waveform bars inside the satellite droplet.
        let bar_heights = [11.0_f32, 22.0, 30.0, 18.0, 12.0];
        let bar_w = 3.5_f32;
        let bar_gap = 3.5_f32;
        let total_w = bar_heights.len() as f32 * bar_w + (bar_heights.len() - 1) as f32 * bar_gap;
        let start_x = sat.x + (sat.width - total_w) * 0.5;
        let center_y = sat.y + sat.height * 0.5;
        let bar_color = if dark_ink_mode {
            Color::from_srgb8(18, 24, 40, 220)
        } else {
            Color::from_srgb8(255, 255, 255, 242)
        };
        let bar_shadow = Color::from_srgb8(8, 12, 28, 140);
        for (idx, h) in bar_heights.into_iter().enumerate() {
            let bx = start_x + idx as f32 * (bar_w + bar_gap);
            let by = center_y - h * 0.5;
            if !dark_ink_mode {
                push_rounded_quad(
                    out,
                    Rect::new(bx, by + 1.0, bar_w, h),
                    bar_shadow,
                    bar_w * 0.5,
                    alpha,
                );
            }
            push_rounded_quad(
                out,
                Rect::new(bx, by, bar_w, h),
                bar_color,
                bar_w * 0.5,
                alpha,
            );
        }
    }
}

/// Shortest edge-to-edge distance between two axis-aligned capsule bounding rects.
fn capsule_edge_distance(a: Rect, b: Rect) -> f32 {
    let dx = (a.x - (b.x + b.width)).max(b.x - (a.x + a.width)).max(0.0);
    let dy = (a.y - (b.y + b.height))
        .max(b.y - (a.y + a.height))
        .max(0.0);
    (dx * dx + dy * dy).sqrt()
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

/// Emits crisp foreground text with a soft multi-pass drop shadow so white copy on clear glass
/// stays effortlessly legible (4.5:1+ contrast) across both bright and dark scenic regions.
fn emit_soft_shadowed_text(
    paragraph: &ShapedParagraph,
    origin: [f32; 2],
    color: Color,
    out: &mut DrawList,
) {
    let halo = Color::from_srgb8(6, 10, 24, 92);
    let contact = Color::from_srgb8(6, 10, 24, 196);
    let _ = paragraph.emit_draw_list([origin[0] - 0.5, origin[1] + 1.6], halo, out);
    let _ = paragraph.emit_draw_list([origin[0] + 0.5, origin[1] + 1.6], halo, out);
    let _ = paragraph.emit_draw_list([origin[0], origin[1] + 0.9], contact, out);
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
            p.border_color = Color::from_srgb8(255, 255, 255, 76);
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
