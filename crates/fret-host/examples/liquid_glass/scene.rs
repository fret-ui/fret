//! macOS 26 Tahoe / iOS 26 Liquid Glass showcase state, 2nd-order damped spring physics,
//! live `smin` liquid morphing geometry, cached typography, and Apple HIG draw-list composition.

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
pub const MIN_WINDOW_SIZE: [u32; 2] = [880, 580];
pub const DEFAULT_MATERIAL_ID: MaterialId = MaterialId(1);
pub const DEFAULT_MORPH_MATERIAL_ID: MaterialId = MaterialId(2);
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
pub const LIQUID_GLASS_BLUR_RADIUS: f32 = 6.0;
#[cfg(feature = "backend-wgpu")]
pub const LIQUID_GLASS_BACKDROP_PADDING: f32 = 64.0;

const LENS_SIZE: [f32; 2] = [268.0, 96.0];
const SATELLITE_SIZE: f32 = 76.0;
const MORPH_SMOOTH_K: f32 = 46.0;
const DEFAULT_LENS_ORIGIN: [f32; 2] = [246.0, 356.0];
const DEFAULT_SATELLITE_GAP: f32 = 14.0;

const CANVAS_MARGIN: f32 = 36.0;
const TOP_BAR_Y: f32 = 24.0;
const TOP_BAR_H: f32 = 48.0;
const TAB_BAR_H: f32 = 56.0;
const TAB_BAR_W: f32 = 408.0;
const SEARCH_BTN_SIZE: f32 = 56.0;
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

const TAB_LABELS: [&str; 4] = ["Library", "Collections", "Favorites", "Albums"];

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

/// Selectable optical profiles for the interactive Liquid Glass lens.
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

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::ClearApple => "Clear",
            Self::FrostedPanel => "Regular",
            Self::CrystalLens => "Lens",
            Self::DarkObsidian => "Dark",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::ClearApple => "Clear Glass",
            Self::FrostedPanel => "Regular Glass",
            Self::CrystalLens => "Crystal Lens",
            Self::DarkObsidian => "Dark Glass",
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
    Tab(usize),
}

#[derive(Debug, Clone, Copy)]
struct DragState {
    pointer: PointerId,
    grab_offset: [f32; 2],
}

/// Resolved logical geometry for interactive hit-testing, morphing, and painting.
#[derive(Debug, Clone, Copy)]
pub struct SceneLayout {
    pub brand_pill: Rect,
    pub mode_bar: Rect,
    pub preset_rects: [Rect; 4],
    pub a11y_bar: Rect,
    pub reduce_transparency: Rect,
    pub increase_contrast: Rect,
    pub photo_cards: [Rect; 3],
    pub lens: Rect,
    pub satellite: Rect,
    pub tab_bar: Rect,
    pub tab_rects: [Rect; 4],
    pub search_button: Rect,
}

impl SceneLayout {
    pub fn compute(bounds: Rect, lens_origin: [f32; 2], squish: f32, velocity: [f32; 2]) -> Self {
        let w = bounds.width.max(640.0);
        let h = bounds.height.max(480.0);

        let brand_pill = Rect::new(
            bounds.x + CANVAS_MARGIN,
            bounds.y + TOP_BAR_Y,
            158.0,
            TOP_BAR_H,
        );

        let a11y_w = 104.0;
        let a11y_bar = Rect::new(
            bounds.x + w - CANVAS_MARGIN - a11y_w,
            bounds.y + TOP_BAR_Y,
            a11y_w,
            TOP_BAR_H,
        );
        let reduce_transparency = Rect::new(
            a11y_bar.x + 6.0,
            a11y_bar.y + 6.0,
            44.0,
            a11y_bar.height - 12.0,
        );
        let increase_contrast = Rect::new(
            a11y_bar.x + 54.0,
            a11y_bar.y + 6.0,
            44.0,
            a11y_bar.height - 12.0,
        );

        let mode_w = 324.0;
        let mode_bar = Rect::new(
            a11y_bar.x - 12.0 - mode_w,
            bounds.y + TOP_BAR_Y,
            mode_w,
            TOP_BAR_H,
        );
        let seg_pad = 6.0;
        let seg_w = (mode_bar.width - seg_pad * 2.0) / 4.0;
        let preset_rects = std::array::from_fn(|i| {
            Rect::new(
                mode_bar.x + seg_pad + i as f32 * seg_w,
                mode_bar.y + seg_pad,
                seg_w,
                mode_bar.height - seg_pad * 2.0,
            )
        });

        let dock_total_w = TAB_BAR_W + 14.0 + SEARCH_BTN_SIZE;
        let dock_x = bounds.x + (w - dock_total_w) * 0.5;
        let dock_y = bounds.y + h - TAB_BAR_H - 26.0;
        let tab_bar = Rect::new(dock_x, dock_y, TAB_BAR_W, TAB_BAR_H);
        let tab_pad = 6.0;
        let tab_w = (tab_bar.width - tab_pad * 2.0) / 4.0;
        let tab_rects = std::array::from_fn(|i| {
            Rect::new(
                tab_bar.x + tab_pad + i as f32 * tab_w,
                tab_bar.y + tab_pad,
                tab_w,
                tab_bar.height - tab_pad * 2.0,
            )
        });
        let search_button = Rect::new(
            tab_bar.x + tab_bar.width + 14.0,
            dock_y,
            SEARCH_BTN_SIZE,
            SEARCH_BTN_SIZE,
        );

        let gallery_top = bounds.y + TOP_BAR_Y + TOP_BAR_H + 24.0;
        let gallery_bottom = dock_y - 26.0;
        let gallery_h = (gallery_bottom - gallery_top).max(240.0);
        let card_gap = 22.0;
        let card_w = ((w - CANVAS_MARGIN * 2.0 - card_gap * 2.0) / 3.0).max(160.0);
        let photo_cards = std::array::from_fn(|i| {
            Rect::new(
                bounds.x + CANVAS_MARGIN + i as f32 * (card_w + card_gap),
                gallery_top,
                card_w,
                gallery_h,
            )
        });

        let base_lens_w = LENS_SIZE[0].min((w - 48.0).max(200.0));
        let base_lens_h = LENS_SIZE[1];
        let clamped_x = lens_origin[0].clamp(bounds.x + 16.0, bounds.x + w - base_lens_w - 16.0);
        let clamped_y = lens_origin[1].clamp(bounds.y + 16.0, bounds.y + h - base_lens_h - 16.0);

        // Press-to-squish + velocity-driven anisotropic liquid stretch/squash (AndroidLiquidGlass).
        let base_scale = 1.0 + 0.035 * squish.clamp(0.0, 1.25);
        let vx_stretch = (velocity[0].abs() / 1400.0).min(0.14);
        let vy_stretch = (velocity[1].abs() / 1400.0).min(0.12);
        let scale_x = base_scale * (1.0 + vx_stretch - vy_stretch * 0.45);
        let scale_y = base_scale * (1.0 + vy_stretch - vx_stretch * 0.45);
        let scaled_w = base_lens_w * scale_x;
        let scaled_h = base_lens_h * scale_y;
        let lens = Rect::new(
            clamped_x - (scaled_w - base_lens_w) * 0.5,
            clamped_y - (scaled_h - base_lens_h) * 0.5,
            scaled_w,
            scaled_h,
        );

        let sat_x = (DEFAULT_LENS_ORIGIN[0] + base_lens_w + DEFAULT_SATELLITE_GAP)
            .min(bounds.x + w - SATELLITE_SIZE - 28.0)
            .max(bounds.x + 24.0);
        let sat_y = (DEFAULT_LENS_ORIGIN[1] + (base_lens_h - SATELLITE_SIZE) * 0.5)
            .clamp(bounds.y + 24.0, dock_y - SATELLITE_SIZE - 24.0);
        let satellite = Rect::new(sat_x, sat_y, SATELLITE_SIZE, SATELLITE_SIZE);

        Self {
            brand_pill,
            mode_bar,
            preset_rects,
            a11y_bar,
            reduce_transparency,
            increase_contrast,
            photo_cards,
            lens,
            satellite,
            tab_bar,
            tab_rects,
            search_button,
        }
    }

    pub fn hit_test(&self, point: [f32; 2]) -> Option<HitTarget> {
        if rect_contains(self.lens, point) {
            return Some(HitTarget::Lens);
        }
        for (idx, rect) in self.preset_rects.into_iter().enumerate() {
            if rect_contains(rect, point) {
                return Some(HitTarget::Preset(OpticalPreset::ALL[idx]));
            }
        }
        if rect_contains(self.reduce_transparency, point) {
            return Some(HitTarget::ReduceTransparency);
        }
        if rect_contains(self.increase_contrast, point) {
            return Some(HitTarget::IncreaseContrast);
        }
        for (idx, rect) in self.tab_rects.into_iter().enumerate() {
            if rect_contains(rect, point) {
                return Some(HitTarget::Tab(idx));
            }
        }
        None
    }

    /// Distance between the draggable lens boundary and the anchor droplet boundary.
    pub fn morph_gap(&self) -> f32 {
        let dx = (self.satellite.x - (self.lens.x + self.lens.width))
            .max(self.lens.x - (self.satellite.x + self.satellite.width))
            .max(0.0);
        let dy = (self.satellite.y - (self.lens.y + self.lens.height))
            .max(self.lens.y - (self.satellite.y + self.satellite.height))
            .max(0.0);
        (dx * dx + dy * dy).sqrt()
    }

    /// True when the `smin` liquid bridge visibly joins the lens and companion droplet.
    pub fn is_morph_fused(&self) -> bool {
        self.morph_gap() < MORPH_SMOOTH_K * 0.92
    }
}

struct CachedLabel {
    text: String,
    font_size: f32,
    weight: FontWeight,
    scale_factor: f32,
    font_scope: Option<fret_render::FontScope>,
    shaped: ShapedParagraph,
}

impl CachedLabel {
    fn new(font_size: f32, weight: FontWeight) -> Self {
        Self {
            text: String::new(),
            font_size,
            weight,
            scale_factor: 0.0,
            font_scope: None,
            shaped: ShapedParagraph::default(),
        }
    }

    fn sync(
        &mut self,
        cache: &mut TextLayoutCache,
        text: &str,
        _max_width: f32,
        scale_factor: f32,
    ) {
        let scale_factor = if scale_factor.is_finite() && scale_factor > 0.0 {
            scale_factor
        } else {
            1.0
        };
        let scope = cache.font_scope();
        let unchanged = self.font_scope == Some(scope)
            && self.text == text
            && (self.scale_factor - scale_factor).abs() < 1e-4;
        if unchanged {
            return;
        }
        self.text.clear();
        self.text.push_str(text);
        self.scale_factor = scale_factor;
        self.font_scope = Some(scope);
        let style = TextStyle::default().with(|s| {
            s.font_size = Length::Px(self.font_size);
            s.font_weight = self.weight;
        });
        cache.shape_paragraph(
            &ParagraphShapeRequest::new(text, style).with_scale_factor(scale_factor),
            &mut self.shaped,
        );
    }

    fn draw(&self, out: &mut DrawList, origin: [f32; 2], color: Color, opacity: f32) {
        let col = Color::from_linear(color.r, color.g, color.b, color.a * opacity);
        let _ = self.shaped.emit_draw_list(origin, col, out);
    }

    fn draw_centered_in(&self, out: &mut DrawList, rect: Rect, color: Color, opacity: f32) {
        let ox = rect.x + (rect.width - self.shaped.width()) * 0.5;
        let oy = rect.y + (rect.height - self.shaped.height()) * 0.5;
        self.draw(out, [ox, oy], color, opacity);
    }

    fn draw_with_shadow(
        &self,
        out: &mut DrawList,
        origin: [f32; 2],
        color: Color,
        shadow: Color,
        opacity: f32,
    ) {
        self.draw(out, [origin[0], origin[1] + 1.0], shadow, opacity);
        self.draw(out, origin, color, opacity);
    }

    fn draw_centered_with_shadow(
        &self,
        out: &mut DrawList,
        rect: Rect,
        color: Color,
        shadow: Color,
        opacity: f32,
    ) {
        let ox = rect.x + (rect.width - self.shaped.width()) * 0.5;
        let oy = rect.y + (rect.height - self.shaped.height()) * 0.5;
        self.draw(out, [ox, oy + 1.0], shadow, opacity);
        self.draw(out, [ox, oy], color, opacity);
    }
}

struct CachedTypography {
    brand_title: CachedLabel,
    brand_sub: CachedLabel,
    preset_labels: [CachedLabel; 4],
    a11y_t: CachedLabel,
    a11y_c: CachedLabel,
    card_titles: [CachedLabel; 3],
    card_subtitles: [CachedLabel; 3],
    lens_title: CachedLabel,
    lens_hint: CachedLabel,
    tab_labels: [CachedLabel; 4],
}

impl CachedTypography {
    fn new() -> Self {
        Self {
            brand_title: CachedLabel::new(15.5, FontWeight::BOLD),
            brand_sub: CachedLabel::new(13.5, FontWeight::NORMAL),
            preset_labels: std::array::from_fn(|_| CachedLabel::new(13.0, FontWeight::BOLD)),
            a11y_t: CachedLabel::new(13.5, FontWeight::BOLD),
            a11y_c: CachedLabel::new(13.5, FontWeight::BOLD),
            card_titles: std::array::from_fn(|_| CachedLabel::new(20.0, FontWeight::BOLD)),
            card_subtitles: std::array::from_fn(|_| CachedLabel::new(12.5, FontWeight::NORMAL)),
            lens_title: CachedLabel::new(17.5, FontWeight::BOLD),
            lens_hint: CachedLabel::new(11.5, FontWeight::NORMAL),
            tab_labels: std::array::from_fn(|_| CachedLabel::new(13.0, FontWeight::BOLD)),
        }
    }
}

/// Interactive showcase state shared across GPU and CPU `fret-host` backends.
pub struct LiquidGlassScene {
    material_id: MaterialId,
    morph_material_id: MaterialId,
    viewport: Rect,
    lens_x: Spring1D,
    lens_y: Spring1D,
    press_squish: Spring1D,
    pub preset: OpticalPreset,
    pub active_tab: usize,
    pub reduce_transparency: bool,
    pub increase_contrast: bool,
    pub reduce_motion: bool,
    hovered: Option<HitTarget>,
    drag: Option<DragState>,
    text: CachedTypography,
}

impl Default for LiquidGlassScene {
    fn default() -> Self {
        Self::new()
    }
}

impl LiquidGlassScene {
    pub fn new() -> Self {
        Self {
            material_id: DEFAULT_MATERIAL_ID,
            morph_material_id: DEFAULT_MORPH_MATERIAL_ID,
            viewport: Rect::new(0.0, 0.0, WINDOW_SIZE[0] as f32, WINDOW_SIZE[1] as f32),
            lens_x: Spring1D::new(
                DEFAULT_LENS_ORIGIN[0],
                POS_SPRING_STIFFNESS,
                POS_SPRING_DAMPING,
                POS_SETTLE_EPS,
                VEL_SETTLE_EPS,
            ),
            lens_y: Spring1D::new(
                DEFAULT_LENS_ORIGIN[1],
                POS_SPRING_STIFFNESS,
                POS_SPRING_DAMPING,
                POS_SETTLE_EPS,
                VEL_SETTLE_EPS,
            ),
            press_squish: Spring1D::new(
                0.0,
                SQUISH_SPRING_STIFFNESS,
                SQUISH_SPRING_DAMPING,
                SQUISH_SETTLE_EPS,
                SQUISH_VEL_SETTLE_EPS,
            ),
            preset: OpticalPreset::ClearApple,
            active_tab: 0,
            reduce_transparency: false,
            increase_contrast: false,
            reduce_motion: false,
            hovered: None,
            drag: None,
            text: CachedTypography::new(),
        }
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
    pub fn material_id(&self) -> MaterialId {
        self.material_id
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu", test))]
    pub fn morph_material_id(&self) -> MaterialId {
        self.morph_material_id
    }

    #[cfg(any(feature = "backend-wgpu", test))]
    pub fn set_material_id(&mut self, id: MaterialId) -> bool {
        if id == MaterialId(0) || self.material_id == id {
            return false;
        }
        self.material_id = id;
        true
    }

    #[cfg(any(feature = "backend-wgpu", test))]
    pub fn set_morph_material_id(&mut self, id: MaterialId) -> bool {
        if id == MaterialId(0) || self.morph_material_id == id {
            return false;
        }
        self.morph_material_id = id;
        true
    }

    pub fn set_viewport(&mut self, bounds: Rect) {
        if bounds.width > 0.0 && bounds.height > 0.0 {
            self.viewport = bounds;
        }
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    pub fn set_reduce_motion(&mut self, enabled: bool) -> bool {
        if self.reduce_motion == enabled {
            return false;
        }
        self.reduce_motion = enabled;
        if enabled {
            self.lens_x.snap_to(self.lens_x.target);
            self.lens_y.snap_to(self.lens_y.target);
            self.press_squish.snap_to(self.press_squish.target);
        }
        true
    }

    pub fn has_active_springs(&self) -> bool {
        !self.lens_x.is_settled() || !self.lens_y.is_settled() || !self.press_squish.is_settled()
    }

    pub fn step_springs(&mut self, dt: f32) -> bool {
        if self.reduce_motion {
            let mut moved = false;
            if !self.lens_x.is_settled() {
                self.lens_x.snap_to(self.lens_x.target);
                moved = true;
            }
            if !self.lens_y.is_settled() {
                self.lens_y.snap_to(self.lens_y.target);
                moved = true;
            }
            if !self.press_squish.is_settled() {
                self.press_squish.snap_to(self.press_squish.target);
                moved = true;
            }
            return moved;
        }
        let mx = self.lens_x.step(dt);
        let my = self.lens_y.step(dt);
        let ms = self.press_squish.step(dt);
        mx || my || ms
    }

    pub fn layout(&self) -> SceneLayout {
        SceneLayout::compute(
            self.viewport,
            [self.lens_x.value, self.lens_y.value],
            self.press_squish.value,
            [self.lens_x.velocity, self.lens_y.velocity],
        )
    }

    pub fn cursor_icon(&self) -> CursorIcon {
        if self.drag.is_some() {
            return CursorIcon::Grabbing;
        }
        match self.hovered {
            Some(HitTarget::Lens) => CursorIcon::Grab,
            Some(
                HitTarget::Preset(_)
                | HitTarget::ReduceTransparency
                | HitTarget::IncreaseContrast
                | HitTarget::Tab(_),
            ) => CursorIcon::Pointer,
            None => CursorIcon::Default,
        }
    }

    fn apply_accessibility(&self, params: LiquidGlassParams) -> LiquidGlassParams {
        params
            .with_reduced_transparency(self.reduce_transparency)
            .with_increased_contrast(self.increase_contrast)
            .with_reduced_motion(self.reduce_motion)
            .with_caustic_shadow(true)
    }

    /// Active optical parameters for the draggable morphing crystal lens (includes press squish).
    pub fn active_lens_params(&self) -> LiquidGlassParams {
        let mut params = self.preset.params();
        let squish = self.press_squish.value.clamp(0.0, 1.25);
        if squish > 1e-4 {
            params.bezel_height = (params.bezel_height - 2.6 * squish).max(4.5);
            params.ior = (params.ior + 0.06 * squish).min(2.2);
            params.refract_strength = (params.refract_strength + 0.25 * squish).min(3.5);
            params.specular = (params.specular + 0.14 * squish).min(2.2);
        }
        self.apply_accessibility(params)
    }

    /// Active optical parameters for floating `.regular` chrome bars (Header, Mode Bar, Tab Bar).
    pub fn active_chrome_params(&self, corner_radius: f32) -> LiquidGlassParams {
        let mut base = if self.preset.is_dark_surface() {
            LiquidGlassParams::dark_glass()
        } else {
            LiquidGlassParams::frosted_panel()
        };
        base.corner_exponent = 2.0;
        self.apply_accessibility(
            base.with_corner_radius(corner_radius)
                .with_bezel(18.0, 10.5),
        )
    }

    /// Live `LiquidGlassMorphGroup` combining the draggable lens and companion droplet.
    pub fn active_morph_group(&self) -> LiquidGlassMorphGroup {
        let layout = self.layout();
        let lens_radius = (layout.lens.height * 0.5).min(layout.lens.width * 0.5);
        let sat_radius = (layout.satellite.height * 0.5).min(layout.satellite.width * 0.5);
        LiquidGlassMorphGroup::new(MORPH_SMOOTH_K)
            .with_capsule(LiquidGlassCapsule::new(layout.lens, lens_radius, 2.0))
            .with_capsule(LiquidGlassCapsule::new(layout.satellite, sat_radius, 2.0))
    }

    fn clamp_lens_target(&self, origin: [f32; 2]) -> [f32; 2] {
        let w = self.viewport.width.max(480.0);
        let h = self.viewport.height.max(420.0);
        let lens_w = LENS_SIZE[0].min((w - 48.0).max(200.0));
        [
            origin[0].clamp(self.viewport.x + 16.0, self.viewport.x + w - lens_w - 16.0),
            origin[1].clamp(
                self.viewport.y + 16.0,
                self.viewport.y + h - LENS_SIZE[1] - 16.0,
            ),
        ]
    }

    fn set_lens_target(&mut self, origin: [f32; 2]) {
        let clamped = self.clamp_lens_target(origin);
        self.lens_x.set_target(clamped[0], self.reduce_motion);
        self.lens_y.set_target(clamped[1], self.reduce_motion);
    }

    pub fn handle_input(&mut self, event: &InputEvent) -> bool {
        let layout = self.layout();
        match event {
            InputEvent::PointerDown {
                id,
                point,
                button: PointerButton::Primary,
            } => match layout.hit_test(*point) {
                Some(HitTarget::Lens) => {
                    self.drag = Some(DragState {
                        pointer: *id,
                        grab_offset: [point[0] - layout.lens.x, point[1] - layout.lens.y],
                    });
                    self.hovered = Some(HitTarget::Lens);
                    self.press_squish.set_target(1.0, self.reduce_motion);
                    true
                }
                Some(HitTarget::Preset(preset)) => {
                    self.hovered = Some(HitTarget::Preset(preset));
                    if self.preset != preset {
                        self.preset = preset;
                        true
                    } else {
                        false
                    }
                }
                Some(HitTarget::ReduceTransparency) => {
                    self.hovered = Some(HitTarget::ReduceTransparency);
                    self.reduce_transparency = !self.reduce_transparency;
                    true
                }
                Some(HitTarget::IncreaseContrast) => {
                    self.hovered = Some(HitTarget::IncreaseContrast);
                    self.increase_contrast = !self.increase_contrast;
                    true
                }
                Some(HitTarget::Tab(idx)) => {
                    self.hovered = Some(HitTarget::Tab(idx));
                    if self.active_tab != idx {
                        self.active_tab = idx;
                        true
                    } else {
                        false
                    }
                }
                None => false,
            },
            InputEvent::PointerMove { id, point, .. } => {
                if let Some(drag) = self.drag
                    && drag.pointer == *id
                {
                    let next = [
                        point[0] - drag.grab_offset[0],
                        point[1] - drag.grab_offset[1],
                    ];
                    self.set_lens_target(next);
                    return true;
                }
                let next_hover = layout.hit_test(*point);
                if next_hover != self.hovered {
                    self.hovered = next_hover;
                    true
                } else {
                    false
                }
            }
            InputEvent::PointerUp {
                id,
                button: PointerButton::Primary,
                ..
            } => {
                if self.drag.is_some_and(|drag| drag.pointer == *id) {
                    self.drag = None;
                    self.press_squish.set_target(0.0, self.reduce_motion);
                    true
                } else {
                    false
                }
            }
            InputEvent::PointerCancel { id } => {
                if self.drag.is_some_and(|drag| drag.pointer == *id) {
                    self.drag = None;
                    self.press_squish.set_target(0.0, self.reduce_motion);
                    true
                } else {
                    false
                }
            }
            InputEvent::PointerLeave { .. } => self.drag.is_none() && self.hovered.take().is_some(),
            InputEvent::KeyDown { stroke, .. } => {
                let step = if stroke.modifiers.shift {
                    NUDGE_FAST_STEP
                } else {
                    NUDGE_STEP
                };
                match &stroke.key {
                    KeyCode::Character(ch) => match ch.as_str() {
                        "1" => self.select_preset(OpticalPreset::ClearApple),
                        "2" => self.select_preset(OpticalPreset::FrostedPanel),
                        "3" => self.select_preset(OpticalPreset::CrystalLens),
                        "4" => self.select_preset(OpticalPreset::DarkObsidian),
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
                    KeyCode::Arrow(NavDirection::Left) => {
                        self.set_lens_target([self.lens_x.target - step, self.lens_y.target]);
                        true
                    }
                    KeyCode::Arrow(NavDirection::Right) => {
                        self.set_lens_target([self.lens_x.target + step, self.lens_y.target]);
                        true
                    }
                    KeyCode::Arrow(NavDirection::Up) => {
                        self.set_lens_target([self.lens_x.target, self.lens_y.target - step]);
                        true
                    }
                    KeyCode::Arrow(NavDirection::Down) => {
                        self.set_lens_target([self.lens_x.target, self.lens_y.target + step]);
                        true
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    fn select_preset(&mut self, preset: OpticalPreset) -> bool {
        if self.preset == preset {
            return false;
        }
        self.preset = preset;
        true
    }

    fn reset(&mut self) -> bool {
        self.preset = OpticalPreset::ClearApple;
        self.active_tab = 0;
        self.reduce_transparency = false;
        self.increase_contrast = false;
        self.drag = None;
        self.press_squish.set_target(0.0, self.reduce_motion);
        self.set_lens_target(DEFAULT_LENS_ORIGIN);
        true
    }

    pub fn sync_text(&mut self, cache: &mut TextLayoutCache, scale_factor: f32) {
        let layout = self.layout();
        self.text
            .brand_title
            .sync(cache, "Photos", 90.0, scale_factor);
        self.text.brand_sub.sync(cache, "Tahoe", 80.0, scale_factor);

        for (idx, preset) in OpticalPreset::ALL.into_iter().enumerate() {
            self.text.preset_labels[idx].sync(
                cache,
                preset.short_label(),
                layout.preset_rects[idx].width,
                scale_factor,
            );
        }
        self.text.a11y_t.sync(cache, "T", 36.0, scale_factor);
        self.text.a11y_c.sync(cache, "C", 36.0, scale_factor);

        let cards = [
            ("Big Sur Coast", "Pacific Highway · 18:42"),
            ("Sierra Ridge", "Emerald Bay · 07:15"),
            ("Kyoto Dusk", "Arashiyama · 20:08"),
        ];
        for (idx, (title, sub)) in cards.into_iter().enumerate() {
            let max_w = layout.photo_cards[idx].width - 44.0;
            self.text.card_titles[idx].sync(cache, title, max_w, scale_factor);
            self.text.card_subtitles[idx].sync(cache, sub, max_w, scale_factor);
        }

        self.text.lens_title.sync(
            cache,
            self.preset.title(),
            layout.lens.width - 36.0,
            scale_factor,
        );
        let hint = if layout.is_morph_fused() {
            "Drag to stretch · Press to squish"
        } else {
            "Drag near droplet to fuse"
        };
        self.text
            .lens_hint
            .sync(cache, hint, layout.lens.width - 36.0, scale_factor);

        for (idx, label) in TAB_LABELS.into_iter().enumerate() {
            self.text.tab_labels[idx].sync(cache, label, layout.tab_rects[idx].width, scale_factor);
        }
    }

    pub fn build_draw_list(&self, bounds: Rect, opacity: f32, out: &mut DrawList) {
        if out.commands().is_empty()
            && let Some(scope) = self.text.brand_title.font_scope
        {
            out.set_font_scope(scope);
        }
        let layout = SceneLayout::compute(
            bounds,
            [self.lens_x.value, self.lens_y.value],
            self.press_squish.value,
            [self.lens_x.velocity, self.lens_y.velocity],
        );

        // Layer 1: Calm full-bleed macOS Tahoe alpine twilight wallpaper + editorial photo gallery.
        // Strictly zero Liquid Glass in the content layer (Apple HIG).
        paint_tahoe_wallpaper(out, bounds, opacity);
        paint_photo_card_big_sur(out, layout.photo_cards[0], &self.text, opacity);
        paint_photo_card_sierra(out, layout.photo_cards[1], &self.text, opacity);
        paint_photo_card_kyoto(out, layout.photo_cards[2], &self.text, opacity);

        // Layer 2: Floating Apple HIG Liquid Glass navigation & control bars.
        self.paint_top_bar(out, &layout, opacity);
        self.paint_bottom_dock(out, &layout, opacity);

        // Layer 3: Interactive draggable crystal Liquid Glass pill + smin companion droplet.
        self.paint_morph_lens(out, &layout, opacity);
    }

    fn paint_top_bar(&self, out: &mut DrawList, layout: &SceneLayout, opacity: f32) {
        let is_dark = self.preset.is_dark_surface();
        let chrome_params = self
            .active_chrome_params(TOP_BAR_H * 0.5)
            .to_payload_bytes();

        // Top-left floating brand pill (`Photos · Tahoe`).
        out.push_material(
            layout.brand_pill,
            self.material_id,
            &chrome_params,
            opacity,
            4,
        );
        let title_col = if is_dark {
            Color::from_srgb8(248, 250, 255, 245)
        } else {
            Color::from_srgb8(252, 253, 255, 248)
        };
        let sub_col = if is_dark {
            Color::from_srgb8(206, 214, 232, 185)
        } else {
            Color::from_srgb8(236, 240, 248, 195)
        };
        let text_shadow = Color::from_srgb8(10, 14, 24, 96);
        self.text.brand_title.draw_with_shadow(
            out,
            [layout.brand_pill.x + 24.0, layout.brand_pill.y + 14.0],
            title_col,
            text_shadow,
            opacity,
        );
        self.text.brand_sub.draw_with_shadow(
            out,
            [layout.brand_pill.x + 88.0, layout.brand_pill.y + 15.5],
            sub_col,
            text_shadow,
            opacity,
        );

        // Top-right floating mode segmented bar (`Clear | Regular | Lens | Dark`).
        out.push_material(
            layout.mode_bar,
            self.material_id,
            &chrome_params,
            opacity,
            4,
        );
        for (idx, preset) in OpticalPreset::ALL.into_iter().enumerate() {
            let rect = layout.preset_rects[idx];
            let selected = self.preset == preset;
            let hovered = self.hovered == Some(HitTarget::Preset(preset));
            if selected || hovered {
                let fill = if selected {
                    if is_dark {
                        Color::from_srgb8(255, 255, 255, 48)
                    } else {
                        Color::from_srgb8(255, 255, 255, 68)
                    }
                } else {
                    Color::from_srgb8(255, 255, 255, 24)
                };
                push_rounded_rect(out, rect, fill, rect.height * 0.5, opacity);
            }
            let label_col = if selected {
                Color::from_srgb8(255, 255, 255, 255)
            } else {
                Color::from_srgb8(242, 246, 255, 212)
            };
            self.text.preset_labels[idx].draw_centered_with_shadow(
                out,
                rect,
                label_col,
                text_shadow,
                opacity,
            );
        }

        // Top-right floating accessibility capsule (`T` Reduce Transparency, `C` Increase Contrast).
        out.push_material(
            layout.a11y_bar,
            self.material_id,
            &chrome_params,
            opacity,
            4,
        );
        for (rect, label, active, target) in [
            (
                layout.reduce_transparency,
                &self.text.a11y_t,
                self.reduce_transparency,
                HitTarget::ReduceTransparency,
            ),
            (
                layout.increase_contrast,
                &self.text.a11y_c,
                self.increase_contrast,
                HitTarget::IncreaseContrast,
            ),
        ] {
            let hovered = self.hovered == Some(target);
            if active || hovered {
                let fill = if active {
                    Color::from_srgb8(10, 132, 255, 195)
                } else {
                    Color::from_srgb8(255, 255, 255, 28)
                };
                push_rounded_rect(out, rect, fill, rect.height * 0.5, opacity);
            }
            let col = if active {
                Color::WHITE
            } else {
                Color::from_srgb8(242, 246, 255, 218)
            };
            label.draw_centered_with_shadow(out, rect, col, text_shadow, opacity);
        }
    }

    fn paint_bottom_dock(&self, out: &mut DrawList, layout: &SceneLayout, opacity: f32) {
        let chrome_params = self
            .active_chrome_params(TAB_BAR_H * 0.5)
            .to_payload_bytes();
        let text_shadow = Color::from_srgb8(8, 12, 22, 108);

        // Signature iOS 26 / macOS 26 floating Liquid Glass Tab Bar.
        out.push_material(layout.tab_bar, self.material_id, &chrome_params, opacity, 4);
        for (idx, rect) in layout.tab_rects.into_iter().enumerate() {
            let selected = self.active_tab == idx;
            let hovered = self.hovered == Some(HitTarget::Tab(idx));
            if selected || hovered {
                let fill = if selected {
                    Color::from_srgb8(255, 255, 255, 58)
                } else {
                    Color::from_srgb8(255, 255, 255, 24)
                };
                push_rounded_rect(out, rect, fill, rect.height * 0.5, opacity);
            }
            let col = if selected {
                Color::WHITE
            } else {
                Color::from_srgb8(236, 242, 252, 206)
            };
            self.text.tab_labels[idx].draw_centered_with_shadow(
                out,
                rect,
                col,
                text_shadow,
                opacity,
            );
        }

        // Separate floating circular Liquid Glass Search button beside the Tab Bar.
        let search_params = self
            .active_chrome_params(SEARCH_BTN_SIZE * 0.5)
            .to_payload_bytes();
        out.push_material(
            layout.search_button,
            self.material_id,
            &search_params,
            opacity,
            4,
        );
        // Clean minimalist search loupe ring + 45-degree handle inside the circular glass droplet.
        let cx = layout.search_button.x + layout.search_button.width * 0.5 - 2.0;
        let cy = layout.search_button.y + layout.search_button.height * 0.5 - 2.0;
        let ring = Rect::new(cx - 7.5, cy - 7.5, 15.0, 15.0);
        let glyph_col = Color::from_srgb8(255, 255, 255, 236);
        push_outlined_rect(out, ring, Color::TRANSPARENT, glyph_col, 2.0, 7.5, opacity);
        for step in 0..4 {
            let d = 5.4 + step as f32 * 1.45;
            push_rounded_rect(
                out,
                Rect::new(cx + d - 1.15, cy + d - 1.15, 2.3, 2.3),
                glyph_col,
                1.15,
                opacity,
            );
        }
    }

    fn paint_morph_lens(&self, out: &mut DrawList, layout: &SceneLayout, opacity: f32) {
        let group = self.active_morph_group();
        let Some(morph_bounds) = group.bounding_rect() else {
            return;
        };
        let payload = self.active_lens_params().to_payload_bytes();
        out.push_material(morph_bounds, self.morph_material_id, &payload, opacity, 4);

        // Pointer-tracking InteractiveHighlight radial press glow (AndroidLiquidGlass).
        let squish = self.press_squish.value.clamp(0.0, 1.0);
        if squish > 1e-3 && !self.reduce_transparency {
            let lens_r = (layout.lens.height * 0.5).min(layout.lens.width * 0.5);
            out.push(DrawCmd::PushClip(ClipShape::new(
                layout.lens,
                Corners::all(lens_r),
            )));
            let focus_local = self
                .drag
                .map(|d| d.grab_offset)
                .unwrap_or([layout.lens.width * 0.5, layout.lens.height * 0.5]);
            let glow_r = layout.lens.height * 1.45;
            let glow_stops = [
                stop(0.0, Color::from_srgb8(255, 255, 255, (52.0 * squish) as u8)),
                stop(
                    0.55,
                    Color::from_srgb8(255, 255, 255, (18.0 * squish) as u8),
                ),
                stop(1.0, Color::from_srgb8(255, 255, 255, 0)),
            ];
            push_gradient_rect(
                out,
                Rect::new(
                    layout.lens.x + focus_local[0] - glow_r,
                    layout.lens.y + focus_local[1] - glow_r,
                    glow_r * 2.0,
                    glow_r * 2.0,
                ),
                radial_oklab(&glow_stops),
                0.0,
                opacity,
            );
            out.push(DrawCmd::PopClip);
        }

        let dark_text = !self.preset.is_dark_surface() && self.reduce_transparency;
        let title_col = if dark_text {
            Color::from_srgb8(20, 24, 34, 242)
        } else {
            Color::from_srgb8(255, 255, 255, 248)
        };
        let hint_col = if dark_text {
            Color::from_srgb8(64, 72, 88, 220)
        } else {
            Color::from_srgb8(244, 248, 255, 218)
        };
        let shadow_col = if dark_text {
            Color::TRANSPARENT
        } else {
            Color::from_srgb8(6, 12, 24, 168)
        };

        // Subtle centered top grab pill.
        let grab_w = 34.0;
        push_rounded_rect(
            out,
            Rect::new(
                layout.lens.x + (layout.lens.width - grab_w) * 0.5,
                layout.lens.y + 11.0,
                grab_w,
                3.5,
            ),
            if dark_text {
                Color::from_srgb8(42, 48, 60, 96)
            } else {
                Color::from_srgb8(255, 255, 255, 138)
            },
            1.75,
            opacity,
        );

        let title_rect = Rect::new(
            layout.lens.x + 18.0,
            layout.lens.y + 24.0,
            layout.lens.width - 36.0,
            26.0,
        );
        let hint_rect = Rect::new(
            layout.lens.x + 18.0,
            layout.lens.y + 54.0,
            layout.lens.width - 36.0,
            22.0,
        );
        if dark_text {
            self.text
                .lens_title
                .draw_centered_in(out, title_rect, title_col, opacity);
            self.text
                .lens_hint
                .draw_centered_in(out, hint_rect, hint_col, opacity);
        } else {
            self.text
                .lens_title
                .draw_centered_with_shadow(out, title_rect, title_col, shadow_col, opacity);
            self.text
                .lens_hint
                .draw_centered_with_shadow(out, hint_rect, hint_col, shadow_col, opacity);
        }

        // Minimal 3-bar audio/optical glyph centered inside the companion morph droplet.
        let sat = layout.satellite;
        let cx = sat.x + sat.width * 0.5;
        let cy = sat.y + sat.height * 0.5;
        let bar_col = if dark_text {
            Color::from_srgb8(28, 34, 46, 224)
        } else {
            Color::from_srgb8(255, 255, 255, 236)
        };
        for (dx, h) in [(-8.0, 14.0), (0.0, 24.0), (8.0, 14.0)] {
            push_rounded_rect(
                out,
                Rect::new(cx + dx - 1.8, cy - h * 0.5, 3.6, h),
                bar_col,
                1.8,
                opacity,
            );
        }
    }
}

fn paint_tahoe_wallpaper(out: &mut DrawList, bounds: Rect, opacity: f32) {
    // Rich coastal twilight sky-to-lake multi-stop Oklab gradient.
    let sky_stops = [
        stop(0.0, Color::from_srgb8(20, 33, 61, 255)),
        stop(0.28, Color::from_srgb8(50, 56, 102, 255)),
        stop(0.52, Color::from_srgb8(130, 82, 112, 255)),
        stop(0.68, Color::from_srgb8(219, 152, 118, 255)),
        stop(0.80, Color::from_srgb8(36, 56, 86, 255)),
        stop(1.0, Color::from_srgb8(14, 24, 42, 255)),
    ];
    push_gradient_rect(out, bounds, linear_oklab(94.0, &sky_stops), 0.0, opacity);

    // Subtle warm sunlit horizon atmosphere across the lake surface.
    let glow_stops = [
        stop(0.0, Color::from_srgb8(255, 214, 168, 112)),
        stop(0.55, Color::from_srgb8(232, 134, 116, 42)),
        stop(1.0, Color::from_srgb8(42, 48, 86, 0)),
    ];
    push_gradient_rect(
        out,
        Rect::new(
            bounds.x + bounds.width * 0.14,
            bounds.y + bounds.height * 0.44,
            bounds.width * 0.72,
            bounds.height * 0.34,
        ),
        radial_oklab(&glow_stops),
        0.0,
        opacity,
    );
}

fn paint_photo_card_big_sur(out: &mut DrawList, rect: Rect, text: &CachedTypography, opacity: f32) {
    let radius = 28.0;
    push_card_shadow(out, rect, radius, opacity);
    out.push(DrawCmd::PushClip(ClipShape::new(
        rect,
        Corners::all(radius),
    )));

    // Warm golden-hour Pacific sky.
    let sky = [
        stop(0.0, Color::from_srgb8(28, 72, 126, 255)),
        stop(0.36, Color::from_srgb8(116, 98, 148, 255)),
        stop(0.62, Color::from_srgb8(234, 126, 92, 255)),
        stop(0.76, Color::from_srgb8(250, 202, 128, 255)),
        stop(1.0, Color::from_srgb8(18, 48, 74, 255)),
    ];
    push_gradient_rect(out, rect, linear_oklab(90.0, &sky), 0.0, opacity);

    // Setting sun halo & crisp solar disc.
    let sun_cx = rect.x + rect.width * 0.68;
    let sun_cy = rect.y + rect.height * 0.50;
    let halo = [
        stop(0.0, Color::from_srgb8(255, 240, 196, 210)),
        stop(0.42, Color::from_srgb8(255, 178, 112, 92)),
        stop(1.0, Color::from_srgb8(240, 124, 96, 0)),
    ];
    push_gradient_rect(
        out,
        Rect::new(sun_cx - 110.0, sun_cy - 110.0, 220.0, 220.0),
        radial_oklab(&halo),
        0.0,
        opacity,
    );
    push_rounded_rect(
        out,
        Rect::new(sun_cx - 26.0, sun_cy - 26.0, 52.0, 52.0),
        Color::from_srgb8(255, 248, 222, 242),
        26.0,
        opacity,
    );

    // Distant coastal headland ridge + deep Pacific ocean band.
    let horizon_y = rect.y + rect.height * 0.60;
    push_rounded_rect(
        out,
        Rect::new(rect.x - 40.0, horizon_y - 42.0, rect.width * 0.72, 110.0),
        Color::from_srgb8(42, 46, 74, 228),
        52.0,
        opacity,
    );
    let sea_rect = Rect::new(
        rect.x,
        horizon_y,
        rect.width,
        rect.y + rect.height - horizon_y,
    );
    let sea = [
        stop(0.0, Color::from_srgb8(34, 68, 96, 255)),
        stop(0.35, Color::from_srgb8(18, 46, 72, 255)),
        stop(1.0, Color::from_srgb8(10, 24, 42, 255)),
    ];
    push_gradient_rect(out, sea_rect, linear_oklab(90.0, &sea), 0.0, opacity);

    // Golden sun-path water shimmer lines (crisp horizontal geometry for lens refraction).
    for (i, (w_ratio, alpha)) in [(0.42, 165), (0.30, 130), (0.20, 102), (0.12, 82)]
        .into_iter()
        .enumerate()
    {
        let rw = rect.width * w_ratio;
        push_rounded_rect(
            out,
            Rect::new(
                sun_cx - rw * 0.5,
                horizon_y + 16.0 + i as f32 * 18.0,
                rw,
                4.0,
            ),
            Color::from_srgb8(255, 214, 146, alpha),
            2.0,
            opacity,
        );
    }

    paint_photo_card_caption(
        out,
        rect,
        &text.card_titles[0],
        &text.card_subtitles[0],
        opacity,
    );
    out.push(DrawCmd::PopClip);
}

fn paint_photo_card_sierra(out: &mut DrawList, rect: Rect, text: &CachedTypography, opacity: f32) {
    let radius = 28.0;
    push_card_shadow(out, rect, radius, opacity);
    out.push(DrawCmd::PushClip(ClipShape::new(
        rect,
        Corners::all(radius),
    )));

    // Bright alpine daylight cerulean sky + luminous snowfield (natural light-mode testbed).
    let sky = [
        stop(0.0, Color::from_srgb8(38, 122, 230, 255)),
        stop(0.34, Color::from_srgb8(116, 186, 250, 255)),
        stop(0.56, Color::from_srgb8(232, 242, 252, 255)),
        stop(1.0, Color::from_srgb8(245, 248, 252, 255)),
    ];
    push_gradient_rect(out, rect, linear_oklab(90.0, &sky), 0.0, opacity);

    // Bright sunlit snow ridge sweeping across the middle (high-contrast bright backdrop).
    let snow_y = rect.y + rect.height * 0.42;
    let snow_slope = [
        stop(0.0, Color::from_srgb8(252, 254, 255, 255)),
        stop(0.65, Color::from_srgb8(226, 236, 248, 255)),
        stop(1.0, Color::from_srgb8(188, 208, 228, 255)),
    ];
    push_gradient_rect(
        out,
        Rect::new(rect.x - 24.0, snow_y, rect.width + 48.0, rect.height * 0.28),
        linear_oklab(78.0, &snow_slope),
        80.0,
        opacity,
    );

    // Emerald alpine lake beneath the snow ridge.
    let lake_y = rect.y + rect.height * 0.64;
    let lake = [
        stop(0.0, Color::from_srgb8(28, 108, 126, 255)),
        stop(0.45, Color::from_srgb8(18, 72, 94, 255)),
        stop(1.0, Color::from_srgb8(12, 38, 56, 255)),
    ];
    push_gradient_rect(
        out,
        Rect::new(rect.x, lake_y, rect.width, rect.y + rect.height - lake_y),
        linear_oklab(90.0, &lake),
        0.0,
        opacity,
    );

    // Crisp glacial shoreline highlight.
    push_rounded_rect(
        out,
        Rect::new(rect.x, lake_y - 2.0, rect.width, 4.0),
        Color::from_srgb8(240, 248, 255, 210),
        0.0,
        opacity,
    );

    paint_photo_card_caption(
        out,
        rect,
        &text.card_titles[1],
        &text.card_subtitles[1],
        opacity,
    );
    out.push(DrawCmd::PopClip);
}

fn paint_photo_card_kyoto(out: &mut DrawList, rect: Rect, text: &CachedTypography, opacity: f32) {
    let radius = 28.0;
    push_card_shadow(out, rect, radius, opacity);
    out.push(DrawCmd::PushClip(ClipShape::new(
        rect,
        Corners::all(radius),
    )));

    // Deep atmospheric indigo-crimson evening twilight.
    let dusk = [
        stop(0.0, Color::from_srgb8(17, 21, 38, 255)),
        stop(0.38, Color::from_srgb8(40, 34, 68, 255)),
        stop(0.64, Color::from_srgb8(116, 48, 66, 255)),
        stop(1.0, Color::from_srgb8(16, 20, 34, 255)),
    ];
    push_gradient_rect(out, rect, linear_oklab(90.0, &dusk), 0.0, opacity);

    // Warm vermilion lantern/moon atmospheric glow.
    let moon_cx = rect.x + rect.width * 0.50;
    let moon_cy = rect.y + rect.height * 0.44;
    let glow = [
        stop(0.0, Color::from_srgb8(255, 166, 108, 200)),
        stop(0.45, Color::from_srgb8(232, 92, 74, 88)),
        stop(1.0, Color::from_srgb8(64, 34, 58, 0)),
    ];
    push_gradient_rect(
        out,
        Rect::new(moon_cx - 115.0, moon_cy - 115.0, 230.0, 230.0),
        radial_oklab(&glow),
        0.0,
        opacity,
    );
    push_rounded_rect(
        out,
        Rect::new(moon_cx - 24.0, moon_cy - 24.0, 48.0, 48.0),
        Color::from_srgb8(255, 224, 178, 238),
        24.0,
        opacity,
    );

    // Calm evening river & warm reflection bars.
    let river_y = rect.y + rect.height * 0.62;
    let river = [
        stop(0.0, Color::from_srgb8(28, 26, 48, 255)),
        stop(1.0, Color::from_srgb8(11, 14, 24, 255)),
    ];
    push_gradient_rect(
        out,
        Rect::new(rect.x, river_y, rect.width, rect.y + rect.height - river_y),
        linear_oklab(90.0, &river),
        0.0,
        opacity,
    );
    for (i, (w_ratio, alpha)) in [(0.34, 152), (0.24, 118), (0.14, 88)]
        .into_iter()
        .enumerate()
    {
        let rw = rect.width * w_ratio;
        push_rounded_rect(
            out,
            Rect::new(
                moon_cx - rw * 0.5,
                river_y + 18.0 + i as f32 * 18.0,
                rw,
                3.5,
            ),
            Color::from_srgb8(255, 146, 102, alpha),
            1.75,
            opacity,
        );
    }

    paint_photo_card_caption(
        out,
        rect,
        &text.card_titles[2],
        &text.card_subtitles[2],
        opacity,
    );
    out.push(DrawCmd::PopClip);
}

fn paint_photo_card_caption(
    out: &mut DrawList,
    rect: Rect,
    title: &CachedLabel,
    subtitle: &CachedLabel,
    opacity: f32,
) {
    let scrim_h = 112.0;
    let scrim = [
        stop(0.0, Color::from_srgb8(8, 12, 22, 0)),
        stop(0.55, Color::from_srgb8(8, 12, 22, 118)),
        stop(1.0, Color::from_srgb8(8, 12, 22, 204)),
    ];
    push_gradient_rect(
        out,
        Rect::new(rect.x, rect.y + rect.height - scrim_h, rect.width, scrim_h),
        linear_oklab(90.0, &scrim),
        0.0,
        opacity,
    );
    let tx = rect.x + 24.0;
    title.draw(
        out,
        [tx, rect.y + rect.height - 64.0],
        Color::from_srgb8(255, 255, 255, 246),
        opacity,
    );
    subtitle.draw(
        out,
        [tx, rect.y + rect.height - 34.0],
        Color::from_srgb8(222, 230, 244, 198),
        opacity,
    );
}

fn stop(offset: f32, color: Color) -> GradientStop {
    GradientStop { color, offset }
}

fn linear_oklab<'a>(angle_deg: f32, stops: &'a [GradientStop]) -> GradientView<'a> {
    GradientView::Linear {
        angle: angle_deg.to_radians(),
        stops,
        color_space: GradientColorSpace::Oklab,
    }
}

fn radial_oklab<'a>(stops: &'a [GradientStop]) -> GradientView<'a> {
    GradientView::Radial {
        center: [0.5, 0.5],
        radius: [0.5, 0.5],
        stops,
        color_space: GradientColorSpace::Oklab,
    }
}

fn push_card_shadow(out: &mut DrawList, rect: Rect, radius: f32, opacity: f32) {
    let shadows = [BoxShadow::new(
        [0.0, 14.0],
        34.0,
        -6.0,
        Color::from_srgb8(6, 10, 20, 112),
        false,
    )];
    let mut dec = QuadDecorationView::default();
    dec.shadows = &shadows;
    let dec_id = out.push_decoration_view(dec);
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
        p.corner_smoothing = 0.6;
        p.decoration = Some(dec_id);
    });
    out.push_quad(
        rect,
        Color::TRANSPARENT,
        BorderWidths::default(),
        opacity,
        paint,
    );
}

fn push_rounded_rect(out: &mut DrawList, bounds: Rect, color: Color, radius: f32, opacity: f32) {
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
    });
    out.push_quad(bounds, color, BorderWidths::default(), opacity, paint);
}

fn push_outlined_rect(
    out: &mut DrawList,
    bounds: Rect,
    fill: Color,
    border: Color,
    border_width: f32,
    radius: f32,
    opacity: f32,
) {
    let paint = QuadPaint::default().with(|p| {
        p.corners = Corners::all(radius);
        p.border_color = border;
    });
    out.push_quad(
        bounds,
        fill,
        BorderWidths::all(border_width),
        opacity,
        paint,
    );
}

fn push_gradient_rect(
    out: &mut DrawList,
    bounds: Rect,
    gradient: GradientView<'_>,
    radius: f32,
    opacity: f32,
) {
    let mut dec = QuadDecorationView::default();
    dec.gradient = Some(gradient);
    let dec_id = out.push_decoration_view(dec);
    out.push_quad(
        bounds,
        Color::WHITE,
        BorderWidths::default(),
        opacity,
        QuadPaint::default().with(|p| {
            p.corners = Corners::all(radius);
            p.decoration = Some(dec_id);
        }),
    );
}

fn rect_contains(rect: Rect, point: [f32; 2]) -> bool {
    point[0] >= rect.x
        && point[0] <= rect.x + rect.width
        && point[1] >= rect.y
        && point[1] <= rect.y + rect.height
}
