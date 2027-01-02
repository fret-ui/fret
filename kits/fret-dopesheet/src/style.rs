use fret_render::Color;

/// Semantic paint tokens. Geometry is in logical canvas pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub struct DopesheetStyle {
    /// Canvas backdrop.
    pub background: Color,
    /// Alternating sheet row.
    pub alternate_row: Color,
    /// Selected row.
    pub selected_row: Color,
    /// Group header row.
    pub header: Color,
    /// Pane and row dividers.
    pub divider: Color,
    /// Ruler backdrop.
    pub ruler: Color,
    /// Axis labels.
    pub label: Color,
    /// Fine grid.
    pub minor_tick: Color,
    /// Intermediate grid.
    pub medium_tick: Color,
    /// Major grid.
    pub major_tick: Color,
    /// Work interval tint.
    pub work_fill: Color,
    /// Work interval rail.
    pub work_edge: Color,
    /// Dimmed scrim outside the parent sub-sequence context range.
    pub context_scrim: Color,
    /// Loop tint.
    pub loop_fill: Color,
    /// Loop rail.
    pub loop_edge: Color,
    /// Marker pins and spans.
    pub marker: Color,
    /// Playhead line.
    pub playhead: Color,
    /// Scrubber cap.
    pub scrubber: Color,
    /// Linear diamonds.
    pub linear_key: Color,
    /// Bezier knots.
    pub bezier_key: Color,
    /// Held samples.
    pub stepped_key: Color,
    /// Breakdown keyframe fill.
    pub breakdown_key: Color,
    /// Extreme keyframe fill.
    pub extreme_key: Color,
    /// Jitter keyframe fill.
    pub jitter_key: Color,
    /// Moving-hold keyframe fill.
    pub moving_hold_key: Color,
    /// Group summary glyphs.
    pub summary_key: Color,
    /// Key outlines.
    pub key_stroke: Color,
    /// Selected and hovered keys.
    pub selected_key: Color,
    /// Handle knobs.
    pub tangent_handle: Color,
    /// Tangent lines.
    pub tangent_arm: Color,
    /// Sample envelope.
    pub modifier_fill: Color,
    /// Constant hold span bar in dope sheet.
    pub hold_span: Color,
    /// Media body.
    pub clip_body: Color,
    /// Selected media body.
    pub clip_selected: Color,
    /// Media outline.
    pub clip_border: Color,
    /// Clip fade-in and fade-out ramp fill.
    pub clip_fade_fill: Color,
    /// Clip fade curve stroke and draggable handle.
    pub clip_fade_edge: Color,
    /// Crossfade diagonals.
    pub crossfade: Color,
    /// Media lap seams.
    pub loop_tick: Color,
    /// Reversal and warp stripes.
    pub warp_badge: Color,
    /// Discrete track latched state band fill.
    pub discrete_band: Color,
    /// Gesture preview.
    pub ghost: Color,
    /// Ephemeral ghost reference curve stroke.
    pub ghost_curve: Color,
    /// Marquee interior.
    pub marquee_fill: Color,
    /// Marquee outline.
    pub marquee_border: Color,
    /// Magnetic alignment guides.
    pub snap_guide: Color,
    /// Horizontal magnetic value snap guide in the graph editor.
    pub value_snap_guide: Color,
    /// Subtle vertical hover time cursor.
    pub hover_guide: Color,
    /// Active Razor / Blade cut-line preview.
    pub razor_guide: Color,
    /// Blocked Razor / Blade cut-line preview.
    pub razor_blocked: Color,
    /// Informational quaternion hemisphere auto-align badge (`±q`).
    pub quat_discontinuity_info: Color,
    /// Warning quaternion Hermite 360-degree flip badge (`±q`).
    pub quat_discontinuity_warn: Color,
    /// Live drag-feedback HUD capsule background.
    pub hud_fill: Color,
    /// Live drag-feedback HUD capsule border.
    pub hud_border: Color,
    /// Live drag-feedback HUD constraint-wall / warning accent.
    pub hud_warning: Color,
    /// Key radius.
    pub key_radius: f32,
    /// Tangent handle radius.
    pub handle_radius: f32,
    /// Curve stroke width.
    pub curve_width: f32,
    /// Outline width.
    pub border_width: f32,
    /// Playhead width.
    pub playhead_width: f32,
    /// Scrubber half width.
    pub cap_radius: f32,
    /// Clip corner radius.
    pub clip_radius: f32,
    /// Vertical clip row padding.
    pub clip_inset: f32,
    /// Logical font size for shaped typography.
    pub font_size: f32,
    /// Curve palette indexed by the projected color token modulo four.
    pub curves: [Color; 4],
}

impl Default for DopesheetStyle {
    fn default() -> Self {
        Self::dark()
    }
}

impl DopesheetStyle {
    /// Dark timeline palette.
    #[must_use]
    pub fn dark() -> Self {
        Self {
            background: Color::from_srgb8(18, 25, 35, 255),
            alternate_row: Color::from_srgb8(25, 35, 50, 255),
            selected_row: Color::from_srgb8(40, 65, 99, 255),
            header: Color::from_srgb8(32, 46, 64, 255),
            divider: Color::from_srgb8(82, 100, 124, 255),
            ruler: Color::from_srgb8(32, 43, 59, 255),
            label: Color::from_srgb8(196, 210, 229, 255),
            minor_tick: Color::from_srgb8(118, 139, 168, 255),
            medium_tick: Color::from_srgb8(152, 171, 196, 255),
            major_tick: Color::from_srgb8(178, 197, 223, 255),
            work_fill: Color::from_srgb8(128, 170, 255, 13),
            work_edge: Color::from_srgb8(145, 186, 255, 255),
            context_scrim: Color::from_srgb8(8, 12, 18, 118),
            loop_fill: Color::from_srgb8(69, 217, 196, 18),
            loop_edge: Color::from_srgb8(84, 220, 199, 255),
            marker: Color::from_srgb8(255, 170, 101, 255),
            playhead: Color::from_srgb8(255, 161, 175, 255),
            scrubber: Color::from_srgb8(255, 133, 153, 255),
            linear_key: Color::from_srgb8(192, 215, 255, 255),
            bezier_key: Color::from_srgb8(114, 230, 193, 255),
            stepped_key: Color::from_srgb8(211, 172, 255, 255),
            breakdown_key: Color::from_srgb8(86, 204, 242, 255),
            extreme_key: Color::from_srgb8(255, 118, 117, 255),
            jitter_key: Color::from_srgb8(163, 230, 53, 255),
            moving_hold_key: Color::from_srgb8(148, 163, 184, 255),
            summary_key: Color::from_srgb8(248, 249, 255, 255),
            key_stroke: Color::from_srgb8(10, 16, 26, 255),
            selected_key: Color::from_srgb8(255, 218, 115, 255),
            tangent_handle: Color::from_srgb8(255, 229, 161, 255),
            tangent_arm: Color::from_srgb8(233, 199, 128, 255),
            modifier_fill: Color::from_srgb8(184, 146, 255, 99),
            hold_span: Color::from_srgb8(178, 146, 235, 110),
            clip_body: Color::from_srgb8(40, 87, 135, 255),
            clip_selected: Color::from_srgb8(36, 109, 115, 255),
            clip_border: Color::from_srgb8(131, 182, 236, 255),
            clip_fade_fill: Color::from_srgb8(12, 20, 32, 135),
            clip_fade_edge: Color::from_srgb8(219, 234, 254, 220),
            crossfade: Color::from_srgb8(255, 209, 128, 255),
            loop_tick: Color::from_srgb8(175, 229, 255, 255),
            warp_badge: Color::from_srgb8(136, 239, 226, 255),
            discrete_band: Color::from_srgb8(54, 78, 108, 160),
            ghost: Color::from_srgb8(168, 234, 255, 150),
            ghost_curve: Color::from_srgb8(148, 197, 255, 120),
            marquee_fill: Color::from_srgb8(112, 186, 255, 44),
            marquee_border: Color::from_srgb8(144, 198, 255, 255),
            snap_guide: Color::from_srgb8(255, 146, 238, 255),
            value_snap_guide: Color::from_srgb8(114, 230, 193, 210),
            hover_guide: Color::from_srgb8(196, 210, 229, 52),
            razor_guide: Color::from_srgb8(255, 118, 117, 240),
            razor_blocked: Color::from_srgb8(148, 163, 184, 160),
            quat_discontinuity_info: Color::from_srgb8(96, 165, 250, 230),
            quat_discontinuity_warn: Color::from_srgb8(248, 113, 113, 245),
            hud_fill: Color::from_srgb8(22, 31, 45, 235),
            hud_border: Color::from_srgb8(117, 173, 255, 230),
            hud_warning: Color::from_srgb8(248, 113, 113, 245),
            key_radius: 5.0,
            handle_radius: 3.5,
            curve_width: 2.0,
            border_width: 1.0,
            playhead_width: 2.0,
            cap_radius: 7.0,
            clip_radius: 5.0,
            clip_inset: 4.0,
            font_size: 11.0,
            curves: [
                Color::from_srgb8(73, 228, 187, 255),
                Color::from_srgb8(117, 173, 255, 255),
                Color::from_srgb8(255, 183, 107, 255),
                Color::from_srgb8(193, 147, 255, 255),
            ],
        }
    }

    /// Light timeline palette.
    #[must_use]
    pub fn light() -> Self {
        Self {
            background: Color::from_srgb8(246, 248, 251, 255),
            alternate_row: Color::from_srgb8(233, 238, 246, 255),
            selected_row: Color::from_srgb8(205, 223, 255, 255),
            header: Color::from_srgb8(223, 230, 239, 255),
            divider: Color::from_srgb8(148, 165, 185, 255),
            ruler: Color::from_srgb8(225, 232, 242, 255),
            label: Color::from_srgb8(52, 69, 92, 255),
            minor_tick: Color::from_srgb8(130, 145, 166, 255),
            medium_tick: Color::from_srgb8(86, 104, 128, 255),
            major_tick: Color::from_srgb8(56, 73, 99, 255),
            work_fill: Color::from_srgb8(32, 92, 186, 10),
            work_edge: Color::from_srgb8(35, 84, 163, 255),
            context_scrim: Color::from_srgb8(15, 23, 42, 46),
            loop_fill: Color::from_srgb8(0, 142, 130, 14),
            loop_edge: Color::from_srgb8(0, 116, 107, 255),
            marker: Color::from_srgb8(165, 76, 0, 255),
            playhead: Color::from_srgb8(206, 22, 72, 255),
            scrubber: Color::from_srgb8(182, 13, 66, 255),
            linear_key: Color::from_srgb8(50, 91, 165, 255),
            bezier_key: Color::from_srgb8(0, 126, 104, 255),
            stepped_key: Color::from_srgb8(120, 63, 183, 255),
            breakdown_key: Color::from_srgb8(2, 132, 199, 255),
            extreme_key: Color::from_srgb8(220, 38, 38, 255),
            jitter_key: Color::from_srgb8(101, 163, 13, 255),
            moving_hold_key: Color::from_srgb8(100, 116, 139, 255),
            summary_key: Color::from_srgb8(44, 57, 75, 255),
            key_stroke: Color::from_srgb8(255, 255, 255, 255),
            selected_key: Color::from_srgb8(166, 80, 0, 255),
            tangent_handle: Color::from_srgb8(130, 58, 4, 255),
            tangent_arm: Color::from_srgb8(159, 96, 28, 255),
            modifier_fill: Color::from_srgb8(116, 51, 171, 80),
            hold_span: Color::from_srgb8(120, 63, 183, 88),
            clip_body: Color::from_srgb8(192, 218, 252, 255),
            clip_selected: Color::from_srgb8(156, 221, 215, 255),
            clip_border: Color::from_srgb8(49, 103, 159, 255),
            clip_fade_fill: Color::from_srgb8(30, 58, 95, 72),
            clip_fade_edge: Color::from_srgb8(30, 64, 175, 220),
            crossfade: Color::from_srgb8(136, 56, 0, 255),
            loop_tick: Color::from_srgb8(24, 77, 132, 255),
            warp_badge: Color::from_srgb8(0, 86, 77, 255),
            discrete_band: Color::from_srgb8(196, 212, 232, 210),
            ghost: Color::from_srgb8(0, 90, 164, 160),
            ghost_curve: Color::from_srgb8(37, 99, 235, 110),
            marquee_fill: Color::from_srgb8(23, 110, 212, 44),
            marquee_border: Color::from_srgb8(3, 87, 170, 255),
            snap_guide: Color::from_srgb8(154, 19, 124, 255),
            value_snap_guide: Color::from_srgb8(0, 126, 104, 200),
            hover_guide: Color::from_srgb8(52, 69, 92, 42),
            razor_guide: Color::from_srgb8(220, 38, 38, 235),
            razor_blocked: Color::from_srgb8(100, 116, 139, 150),
            quat_discontinuity_info: Color::from_srgb8(29, 78, 216, 230),
            quat_discontinuity_warn: Color::from_srgb8(220, 38, 38, 240),
            hud_fill: Color::from_srgb8(255, 255, 255, 242),
            hud_border: Color::from_srgb8(35, 84, 163, 225),
            hud_warning: Color::from_srgb8(220, 38, 38, 240),
            curves: [
                Color::from_srgb8(0, 115, 98, 255),
                Color::from_srgb8(23, 83, 182, 255),
                Color::from_srgb8(170, 72, 0, 255),
                Color::from_srgb8(128, 52, 184, 255),
            ],
            ..Self::dark()
        }
    }

    /// High contrast palette on black.
    #[must_use]
    pub fn high_contrast_dark() -> Self {
        Self::dark().contrast(Color::BLACK, Color::WHITE)
    }

    /// High contrast palette on white.
    #[must_use]
    pub fn high_contrast_light() -> Self {
        Self::light().contrast(Color::WHITE, Color::BLACK)
    }

    fn contrast(self, background: Color, foreground: Color) -> Self {
        Self {
            background,
            ruler: background,
            key_stroke: background,
            label: foreground,
            major_tick: foreground,
            divider: foreground,
            clip_border: foreground,
            curve_width: 2.5,
            border_width: 1.5,
            key_radius: 6.0,
            ..self
        }
    }

    /// Apply the ruler fade with a contrast floor for linear-light compositing.
    #[must_use]
    pub fn ruler_label(&self, fade: f32) -> Color {
        self.label
            .modulate_alpha(0.92 + 0.08 * fade.clamp(0.0, 1.0))
    }

    /// Replace non-finite channels and invalid dimensions before caching or painting.
    #[must_use]
    pub fn sanitized(mut self) -> Self {
        for color in [
            &mut self.background,
            &mut self.alternate_row,
            &mut self.selected_row,
            &mut self.header,
            &mut self.divider,
            &mut self.ruler,
            &mut self.label,
            &mut self.minor_tick,
            &mut self.medium_tick,
            &mut self.major_tick,
            &mut self.work_fill,
            &mut self.work_edge,
            &mut self.context_scrim,
            &mut self.loop_fill,
            &mut self.loop_edge,
            &mut self.marker,
            &mut self.playhead,
            &mut self.scrubber,
            &mut self.linear_key,
            &mut self.bezier_key,
            &mut self.stepped_key,
            &mut self.breakdown_key,
            &mut self.extreme_key,
            &mut self.jitter_key,
            &mut self.moving_hold_key,
            &mut self.summary_key,
            &mut self.key_stroke,
            &mut self.selected_key,
            &mut self.tangent_handle,
            &mut self.tangent_arm,
            &mut self.modifier_fill,
            &mut self.hold_span,
            &mut self.clip_body,
            &mut self.clip_selected,
            &mut self.clip_border,
            &mut self.clip_fade_fill,
            &mut self.clip_fade_edge,
            &mut self.crossfade,
            &mut self.loop_tick,
            &mut self.warp_badge,
            &mut self.discrete_band,
            &mut self.ghost,
            &mut self.ghost_curve,
            &mut self.marquee_fill,
            &mut self.marquee_border,
            &mut self.snap_guide,
            &mut self.value_snap_guide,
            &mut self.hover_guide,
            &mut self.razor_guide,
            &mut self.razor_blocked,
            &mut self.quat_discontinuity_info,
            &mut self.quat_discontinuity_warn,
            &mut self.hud_fill,
            &mut self.hud_border,
            &mut self.hud_warning,
        ]
        .into_iter()
        .chain(&mut self.curves)
        {
            for channel in [&mut color.r, &mut color.g, &mut color.b, &mut color.a] {
                if !channel.is_finite() {
                    *channel = 0.0;
                }
            }
            color.a = color.a.clamp(0.0, 1.0);
        }
        for value in [
            &mut self.key_radius,
            &mut self.handle_radius,
            &mut self.curve_width,
            &mut self.border_width,
            &mut self.playhead_width,
            &mut self.cap_radius,
            &mut self.clip_radius,
            &mut self.clip_inset,
        ] {
            if !value.is_finite() || *value < 0.0 {
                *value = 0.0;
            }
        }
        if !self.font_size.is_finite() || self.font_size <= 0.0 {
            self.font_size = 11.0;
        }
        self
    }
}
