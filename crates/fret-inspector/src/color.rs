//! HDR color state and an adapter for caller-authored `.fret` skins.

mod skin;
mod space;

pub use skin::{
    ColorEdit, ColorEditKind, ColorPickerController, ColorPickerEvent, ColorPickerParts,
    ColorPickerPopover, ColorPickerSession, ColorSettlement, ColorSkinError, EyedropperRequest,
};
pub(crate) use skin::{studio_picker_view, studio_view_if_open};

use fret_render::{
    Color,
    color::{
        ContrastReport, Gamut, Oklch, convert_linear_rgb, gamut_cusp, map_to_gamut, max_chroma,
        measure_contrast, suggest_contrast_lightness,
    },
};
use space::{decode_srgb, encode_srgb, from_hsv, from_okhsl, to_hsv, to_okhsl};

/// Normalized plane x spans the full chroma of both sRGB and Display P3.
pub const PLANE_CHROMA: f64 = 0.4;

/// Gamut geometry uses the exposure-normalized base. Contrast composites the
/// actual, unclipped foreground against the reference.
#[derive(Clone, Copy, Debug)]
pub struct WideColorView {
    base: Oklch,
    base_rgb: [f64; 3],
    linear: Color,
    background: Option<Color>,
}

impl WideColorView {
    /// Returns the exposure-normalized base with the picker's retained hue.
    pub fn oklch(self) -> Oklch {
        self.base
    }
    /// Tests the base RGB coordinates against the requested gamut.
    pub fn in_gamut(self, gamut: Gamut) -> bool {
        let rgb = convert_linear_rgb(Gamut::Srgb, gamut, self.base_rgb);
        fret_render::color::in_gamut(rgb)
    }
    /// Measures the foreground against the reference background when available.
    pub fn contrast(self) -> Option<ContrastReport> {
        measure_contrast(self.linear, self.background?, None)
    }
    /// Finds a lightness meeting the requested WCAG and optional APCA thresholds.
    pub fn suggest_lightness(self, gamut: Gamut, wcag: f64, apca: Option<f64>) -> Option<Oklch> {
        suggest_contrast_lightness(self.linear, self.background?, None, gamut, wcag, apca)
    }
    /// Clamps linear RGB to the SDR range while preserving alpha.
    pub fn display_swatch(self) -> Color {
        let [r, g, b] = rgb(self.linear).map(|v| v.clamp(0., 1.) as f32);
        Color::from_linear(r, g, b, self.linear.a)
    }
    fn position(l: f64, c: f64, rtl: bool) -> [f64; 2] {
        let x = (c / PLANE_CHROMA).clamp(0., 1.);
        [if rtl { 1. - x } else { x }, 1. - l.clamp(0., 1.)]
    }
    /// Returns normalized marker coordinates with chroma mirrored for RTL layouts.
    pub fn marker(self, rtl: bool) -> [f64; 2] {
        Self::position(self.base.l, self.base.c, rtl)
    }
    /// Locates the gamut's peak chroma at the current hue in normalized plane coordinates.
    pub fn cusp(self, gamut: Gamut, rtl: bool) -> [f64; 2] {
        let (sin, cos) = self.base.hue_radians().sin_cos();
        let cusp = gamut_cusp(gamut, cos, sin);
        Self::position(cusp.l, cusp.c, rtl)
    }
    /// Locates the maximum in-gamut chroma at this lightness on the normalized plane.
    pub fn boundary(self, gamut: Gamut, lightness: f64, rtl: bool) -> [f64; 2] {
        let (sin, cos) = self.base.hue_radians().sin_cos();
        Self::position(lightness, max_chroma(gamut, lightness, cos, sin), rtl)
    }
}

/// Suggested limits for graphical exposure controls. Numeric entry can exceed them.
pub const EV_SOFT_RANGE: [f64; 2] = [-8.0, 8.0];
/// Suggested exposure increment in stops.
pub const EV_STEP: f64 = 0.1;
const RECENT_LIMIT: usize = 16;

/// Coordinate system for the picker's saturation and tone controls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColorPlane {
    /// HSV saturation and value at a fixed hue.
    #[default]
    Sv,
    /// OKHSL saturation and lightness at a fixed hue.
    Okhsl,
}

/// Presentation format for the picker's RGB channels.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColorReadout {
    /// Linear sRGB channel values, including HDR intensities.
    #[default]
    Linear,
    /// Channel values encoded with the sRGB transfer function.
    Srgb,
    /// Hexadecimal SDR preview of the current color.
    Hex,
}

/// The active plane's third coordinate is HSV value or OKHSL lightness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ColorNumber {
    /// Angular coordinate of the active plane in degrees.
    Hue,
    /// Normalized saturation or absolute chroma in OKLCH mode.
    Saturation,
    /// HSV value or perceptual lightness on the active plane.
    Tone,
    /// Red channel in the current numeric readout.
    Red,
    /// Green channel in the current numeric readout.
    Green,
    /// Blue channel in the current numeric readout.
    Blue,
    /// Opacity from zero to one.
    Alpha,
    /// Binary exposure in stops relative to the base color.
    Exposure,
}

/// The normalized base in linear sRGB and its binary exposure in stops.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Exposure {
    base_rgb: [f64; 3],
    ev: f64,
}

impl Exposure {
    /// Returns linear sRGB channels before applying exposure.
    pub fn base_rgb(self) -> [f64; 3] {
        self.base_rgb
    }

    /// Returns exposure in stops, where zero leaves the base unchanged.
    pub fn ev(self) -> f64 {
        self.ev
    }

    /// Returns the linear multiplier `2^EV` applied to all three channels.
    pub fn intensity(self) -> f64 {
        self.ev.exp2()
    }

    /// Reconstructs the linear RGB channels at `f32` precision.
    pub fn linear_rgb(self) -> [f32; 3] {
        self.base_rgb
            .map(|channel| (channel * self.intensity()) as f32)
    }
}

/// A value the color picker cannot represent or parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ColorValueError {
    /// The input color has invalid linear channels or alpha.
    #[error("color requires finite RGB (nonnegative in legacy mode) and alpha between 0 and 1")]
    InvalidColor,
    /// A numeric edit is nonfinite or cannot be parsed.
    #[error("expected a finite numeric color value")]
    InvalidNumber,
    /// A hex edit is outside the accepted sRGB notation.
    #[error("expected an sRGB hex color")]
    InvalidHex,
    /// Scaling the base channels would produce an unrepresentable linear color.
    #[error("exposure exceeds the representable linear color range")]
    InvalidExposure,
}

#[derive(Debug, Clone, Copy)]
struct WorkingColor {
    linear: Color,
    exposure: Exposure,
    hints: [[f64; 2]; 2],
    wide_hue: f64,
}

impl WorkingColor {
    fn import(linear: Color, minimum_ev: f64, hints: [[f64; 2]; 2]) -> Self {
        let rgb = rgb(linear);
        let peak = rgb.into_iter().fold(0.0, f64::max);
        let ev = minimum_ev.max(peak.log2());
        let base_rgb = rgb.map(|channel| (channel / ev.exp2()).min(1.0));
        Self {
            linear,
            exposure: Exposure { base_rgb, ev },
            hints,
            wide_hue: Oklch::from_linear_rgb(Gamut::Srgb, base_rgb).h,
        }
    }

    fn coordinates(self, plane: ColorPlane) -> [f64; 3] {
        let base = self.exposure.base_rgb.map(|v| v.clamp(0., 1.));
        match plane {
            ColorPlane::Sv => to_hsv(base, self.hints[0]),
            ColorPlane::Okhsl => to_okhsl(base, self.hints[1]),
        }
    }

    fn apply_exposure(&mut self, exposure: Exposure) -> Result<(), ColorValueError> {
        let intensity = exposure.intensity();
        let [r, g, b] = checked_scale(exposure.base_rgb, intensity)?;
        self.exposure = exposure;
        self.linear = Color::from_linear(r, g, b, self.linear.a);
        Ok(())
    }
}

/// The picker's editable color and palette. The linear value is preserved across display changes.
#[derive(Debug)]
pub struct ColorPicker {
    working: WorkingColor,
    plane: ColorPlane,
    oklch: bool,
    extended: bool,
    other_outside: [bool; 2],
    background: Option<Color>,
    readout: ColorReadout,
    saved: Vec<Color>,
    recent: Vec<Color>,
}

impl ColorPicker {
    /// Imports a linear color with nonnegative RGB channels and derives its initial exposure.
    pub fn new(linear: Color) -> Result<Self, ColorValueError> {
        Self::import(linear, false)
    }

    /// Accept extended linear sRGB coordinates, including negative primaries
    /// produced by a Display P3 conversion. Legacy construction stays strict.
    pub fn new_oklch(linear: Color) -> Result<Self, ColorValueError> {
        Self::import(linear, true)
    }

    fn import(linear: Color, extended: bool) -> Result<Self, ColorValueError> {
        validate_color(linear, extended)?;
        let working = WorkingColor::import(linear, 0.0, [[0.0; 2]; 2]);
        Ok(Self {
            working,
            plane: ColorPlane::default(),
            oklch: extended,
            other_outside: [false; 2],
            extended,
            background: None,
            readout: ColorReadout::default(),
            saved: Vec::new(),
            recent: Vec::new(),
        })
    }

    /// Imports another committed value and derives its initial exposure. The UI preferences
    /// and palettes survive binding to a different value.
    pub fn replace_color(&mut self, linear: Color) -> Result<(), ColorValueError> {
        validate_color(linear, self.extended)?;
        self.working = WorkingColor::import(linear, 0.0, [[0.0; 2]; 2]);
        Ok(())
    }

    /// Returns the full linear color with exposure and alpha applied.
    pub fn linear(&self) -> Color {
        self.working.linear
    }

    /// Returns the current decomposition into base color and stops.
    pub fn exposure(&self) -> Exposure {
        self.working.exposure
    }

    /// Returns the retained HSV or OKHSL plane even while OKLCH is active.
    pub fn plane(&self) -> ColorPlane {
        self.plane
    }

    /// Selects a saturation plane and exits OKLCH mode.
    pub fn set_plane(&mut self, plane: ColorPlane) {
        self.oklch = false;
        self.plane = plane;
    }

    /// Opt into the extended plane without changing the legacy plane discriminant.
    pub fn set_oklch(&mut self, enabled: bool) {
        self.extended |= enabled;
        self.oklch = enabled;
    }
    fn chroma_max(&self) -> f64 {
        if self.oklch { PLANE_CHROMA } else { 1. }
    }
    /// Reports whether the plane currently edits OKLCH chroma and lightness.
    pub fn is_oklch(&self) -> bool {
        self.oklch
    }
    /// Sets the backdrop for contrast measurements, or clears it with `None`.
    pub fn set_reference_background(&mut self, background: Option<Color>) {
        self.background = background;
    }
    /// Captures base gamut geometry and foreground contrast inputs for the skin.
    pub fn wide_view(&self) -> WideColorView {
        let base_rgb = self.exposure().base_rgb();
        let mut base = Oklch::from_linear_rgb(Gamut::Srgb, base_rgb);
        base.h = self.working.wide_hue;
        WideColorView {
            base,
            base_rgb,
            linear: self.linear(),
            background: self.background,
        }
    }
    /// Explicitly map the base. Keep extended sRGB coordinates for P3 primaries.
    pub fn map_gamut(&mut self, gamut: Gamut) -> Result<(), ColorValueError> {
        let view = self.wide_view();
        if view.in_gamut(gamut) {
            return Ok(());
        }
        let mapped = map_to_gamut(view.base, gamut);
        let target = mapped.to_linear_rgb(gamut).map(|v| v.clamp(0., 1.));
        self.working.apply_exposure(Exposure {
            base_rgb: convert_linear_rgb(gamut, Gamut::Srgb, target),
            ..self.exposure()
        })
    }

    /// Returns the current RGB display format.
    pub fn readout(&self) -> ColorReadout {
        self.readout
    }

    /// Changes the display format without converting the stored color.
    pub fn set_readout(&mut self, readout: ColorReadout) {
        self.readout = readout;
    }

    /// Hue in degrees and the active plane's saturation and value or lightness in `0..=1`.
    pub fn coordinates(&self) -> [f64; 3] {
        if self.oklch {
            let base = self.wide_view().base;
            return [
                base.h,
                (base.c / PLANE_CHROMA).clamp(0., 1.),
                base.l.clamp(0., 1.),
            ];
        }
        self.working.coordinates(self.plane)
    }

    /// Applies normalized plane coordinates at the current hue, preserving exposure and alpha.
    pub fn set_plane_point(&mut self, saturation: f64, tone: f64) -> Result<(), ColorValueError> {
        self.set_coordinates([self.coordinates()[0], saturation, tone])
    }

    /// Applies a plane point and hue while preserving exposure and alpha.
    pub fn set_coordinates(&mut self, coordinates: [f64; 3]) -> Result<(), ColorValueError> {
        if !coordinates.into_iter().all(f64::is_finite) {
            return Err(ColorValueError::InvalidNumber);
        }
        let [h, s, tone] = coordinates;
        let coordinates = [h.clamp(0.0, 360.0), s.clamp(0.0, 1.0), tone.clamp(0.0, 1.0)];
        if coordinates == self.coordinates() {
            return Ok(());
        }
        if self.oklch {
            let [h, s, l] = coordinates;
            let base_rgb = Oklch::new(l, s * PLANE_CHROMA, h).to_linear_rgb(Gamut::Srgb);
            self.working.apply_exposure(Exposure {
                base_rgb,
                ..self.exposure()
            })?;
            self.working.wide_hue = h;
            self.working.hints[1] = [h, s];
            return Ok(());
        }
        let (hint, base_rgb) = match self.plane {
            ColorPlane::Sv => (0, from_hsv(coordinates)),
            ColorPlane::Okhsl => (1, from_okhsl(coordinates)),
        };
        self.working.apply_exposure(Exposure {
            base_rgb,
            ..self.exposure()
        })?;
        self.working.wide_hue = Oklch::from_linear_rgb(Gamut::Srgb, base_rgb).h;
        self.working.hints[hint] = [coordinates[0], coordinates[1]];
        Ok(())
    }

    /// Linear and sRGB numeric readouts represent the full HDR channels. The sRGB transfer
    /// function extends above 1. Alpha is linear in both readouts.
    pub fn rgb_readout(&self) -> [f64; 3] {
        let rgb = rgb(self.linear());
        if self.readout == ColorReadout::Srgb {
            rgb.map(encode_srgb)
        } else {
            rgb
        }
    }

    /// Reads one editor value in its display units, including absolute chroma for OKLCH.
    pub fn number(&self, field: ColorNumber) -> f64 {
        match field {
            ColorNumber::Hue => self.coordinates()[0],
            ColorNumber::Saturation => {
                let value = self.coordinates()[1];
                if self.oklch {
                    value * PLANE_CHROMA
                } else {
                    value
                }
            }
            ColorNumber::Tone => self.coordinates()[2],
            ColorNumber::Red => self.rgb_readout()[0],
            ColorNumber::Green => self.rgb_readout()[1],
            ColorNumber::Blue => self.rgb_readout()[2],
            ColorNumber::Alpha => self.linear().a.into(),
            ColorNumber::Exposure => self.exposure().ev(),
        }
    }

    /// Applies a finite numeric edit, decoding RGB input when the sRGB readout is active.
    pub fn set_number(&mut self, field: ColorNumber, value: f64) -> Result<(), ColorValueError> {
        if !value.is_finite() {
            return Err(ColorValueError::InvalidNumber);
        }
        match field {
            ColorNumber::Hue | ColorNumber::Saturation | ColorNumber::Tone => {
                let [h, s, tone] = self.coordinates();
                let coordinates = match field {
                    ColorNumber::Hue => [value, s, tone],
                    ColorNumber::Saturation => [
                        h,
                        if self.oklch {
                            value / PLANE_CHROMA
                        } else {
                            value
                        },
                        tone,
                    ],
                    _ => [h, s, value],
                };
                self.set_coordinates(coordinates)
            }
            ColorNumber::Alpha => {
                self.working.linear.a = value.clamp(0.0, 1.0) as f32;
                Ok(())
            }
            ColorNumber::Exposure => self.working.apply_exposure(Exposure {
                ev: value,
                ..self.exposure()
            }),
            ColorNumber::Red | ColorNumber::Green | ColorNumber::Blue => {
                let mut color = self.linear();
                let channel = match field {
                    ColorNumber::Red => &mut color.r,
                    ColorNumber::Green => &mut color.g,
                    _ => &mut color.b,
                };
                let value = if self.extended { value } else { value.max(0.0) };
                *channel = if self.readout == ColorReadout::Srgb {
                    decode_srgb(value)
                } else {
                    value
                } as f32;
                validate_color(color, self.extended)?;
                if color != self.linear() {
                    self.working =
                        WorkingColor::import(color, self.exposure().ev(), self.working.hints);
                }
                Ok(())
            }
        }
    }

    /// Formats the current color for an SDR hex editor.
    pub fn hex_preview(&self) -> String {
        format_hex(self.linear())
    }

    /// Reports whether any linear RGB channel exceeds the range representable by the preview.
    pub fn hex_is_sdr_preview(&self) -> bool {
        rgb(self.linear())
            .into_iter()
            .any(|channel| !(0.0..=1.0).contains(&channel))
    }

    /// A changed hex submission replaces RGB with an SDR value. Six- and three-digit forms
    /// preserve alpha. Re-entering the displayed preview preserves the original HDR value.
    pub fn commit_hex(&mut self, text: &str) -> Result<(), ColorValueError> {
        self.apply_hex(text).map(|_| ())
    }

    fn apply_hex(&mut self, text: &str) -> Result<HexChannels, ColorValueError> {
        let text = text.trim();
        let mut color = Color::from_hex(text).ok_or(ColorValueError::InvalidHex)?;
        let channels = if matches!(text.len(), 4 | 7) {
            color.a = self.linear().a;
            HexChannels::Rgb
        } else {
            HexChannels::Rgba
        };
        if format_hex(color) != self.hex_preview() {
            self.working = WorkingColor::import(color, 0.0, self.working.hints);
        }
        Ok(channels)
    }

    /// Replaces the saved palette atomically, preserving the caller's order.
    pub fn set_saved_swatches(
        &mut self,
        colors: impl IntoIterator<Item = Color>,
    ) -> Result<(), ColorValueError> {
        let mut saved = Vec::new();
        for color in colors {
            validate_color(color, self.extended)?;
            if !saved.contains(&color) {
                saved.push(color);
            }
        }
        self.saved = saved;
        Ok(())
    }

    /// Borrows the user-maintained palette in saved order.
    pub fn saved_swatches(&self) -> &[Color] {
        &self.saved
    }

    /// Borrows distinct committed colors, most recent first.
    pub fn recent_swatches(&self) -> &[Color] {
        &self.recent
    }

    /// Adds the current linear color to the saved palette if absent.
    pub fn save_current(&mut self) {
        let color = self.linear();
        if !self.saved.contains(&color) {
            self.saved.push(color);
        }
    }

    /// Records a committed color. Recent swatches are deduplicated and bounded.
    pub fn remember_current(&mut self) {
        self.remember(self.linear());
    }

    fn remember(&mut self, color: Color) {
        self.recent.retain(|previous| *previous != color);
        self.recent.insert(0, color);
        self.recent.truncate(RECENT_LIMIT);
    }
}

enum HexChannels {
    Rgb,
    Rgba,
}

pub(crate) fn checked_scale(rgb: [f64; 3], gain: f64) -> Result<[f32; 3], ColorValueError> {
    let scaled = rgb.map(|v| (v * gain) as f32);
    if gain > 0.
        && gain.is_finite()
        && scaled
            .iter()
            .zip(rgb)
            .all(|(&v, base)| v.is_finite() && (base == 0. || v != 0.))
    {
        Ok(scaled)
    } else {
        Err(ColorValueError::InvalidExposure)
    }
}
fn rgb(color: Color) -> [f64; 3] {
    [color.r, color.g, color.b].map(f64::from)
}

fn validate_color(color: Color, extended: bool) -> Result<(), ColorValueError> {
    if rgb(color)
        .into_iter()
        .all(|channel| channel.is_finite() && (extended || channel >= 0.0))
        && (0.0..=1.0).contains(&color.a)
    {
        Ok(())
    } else {
        Err(ColorValueError::InvalidColor)
    }
}

fn format_hex(color: Color) -> String {
    let [r, g, b] = rgb(color).map(|channel| to_byte(encode_srgb(channel.min(1.0))));
    let a = to_byte(color.a.into());
    if a == 255 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("#{r:02X}{g:02X}{b:02X}{a:02X}")
    }
}

fn to_byte(value: f64) -> u8 {
    (value * 255.0).round() as u8
}
