//! Perceptual wide-gamut color conversions, analytic Halley gamut mapping, and contrast SSOT.
//!
//! Covers linear sRGB, Display P3, and Rec. 2020 (all D65), CIE XYZ (D65), Björn Ottosson's
//! OKLab/OKLCH perceptual spaces, exact cubic + Halley cusp gamut boundary solving, WCAG 2.1
//! contrast ratio, and APCA `0.0.98G-4g` signed `Lc` lightness contrast.

#![forbid(unsafe_code)]
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]

use crate::Color;

/// Linear RGB working gamut anchored to the CIE D65 white point.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Gamut {
    /// IEC 61966-2-1 sRGB primaries (D65).
    #[default]
    Srgb,
    /// SMPTE RP 431-2 / Apple Display P3 primaries (D65).
    DisplayP3,
    /// ITU-R BT.2020 / Rec. 2020 primaries (D65).
    Rec2020,
}

/// Alias matching design documents that refer to [`Gamut`] as `ColorGamut`.
pub type ColorGamut = Gamut;

/// Cartesian OKLab coordinates (`l` in `0..=1` for SDR, unbounded for HDR).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct Oklab {
    /// Perceptual lightness `L`.
    pub l: f64,
    /// Green-red opponent axis `a`.
    pub a: f64,
    /// Blue-yellow opponent axis `b`.
    pub b: f64,
}

/// Polar OKLCH coordinates (`l` lightness, `c` chroma `>= 0`, `h` hue in degrees `[0, 360)`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct Oklch {
    /// Perceptual lightness `L`.
    pub l: f64,
    /// Chroma `C >= 0`.
    pub c: f64,
    /// Hue angle `h` in degrees, normalized into `[0.0, 360.0)`.
    pub h: f64,
}

/// Maximum-chroma cusp `(L_cusp, C_cusp)` of a linear RGB gamut at a fixed OKLCH hue.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct GamutCusp {
    /// Lightness at the cusp.
    pub l: f64,
    /// Maximum chroma at the cusp.
    pub c: f64,
}

/// WCAG 2.1 conformance tier derived from relative-luminance contrast ratio.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WcagGrade {
    /// Contrast ratio below `3.0:1`.
    #[default]
    Fail,
    /// Contrast ratio `>= 3.0:1` (AA large text / UI components).
    AaLarge,
    /// Contrast ratio `>= 4.5:1` (AA normal text).
    Aa,
    /// Contrast ratio `>= 7.0:1` (AAA enhanced contrast).
    Aaa,
}

/// APCA `0.0.98G-4g` legibility tier derived from `|Lc|`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ApcaLevel {
    /// `|Lc| < 45` (insufficient for readable text).
    #[default]
    Fail,
    /// `|Lc| >= 45` (minimum for large display / non-text spot elements).
    Spot,
    /// `|Lc| >= 60` (large headings and bold UI labels).
    Large,
    /// `|Lc| >= 75` (standard body copy).
    Body,
    /// `|Lc| >= 90` (preferred fluent long-form reading).
    Fluent,
}

/// Combined WCAG 2.1 and APCA contrast evaluation for a foreground/background pair.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
#[non_exhaustive]
pub struct ContrastReport {
    /// WCAG 2.1 contrast ratio in `1.0..=21.0`.
    pub wcag_ratio: f64,
    /// WCAG 2.1 tier for `wcag_ratio`.
    pub wcag_grade: WcagGrade,
    /// Signed APCA `0.0.98G-4g` lightness contrast (`+` dark on light, `-` light on dark).
    pub apca_lc: f64,
    /// APCA legibility tier for `apca_lc.abs()`.
    pub apca_level: ApcaLevel,
}

// ---------------------------------------------------------------------------
// Exact D65 3x3 conversion matrices
// ---------------------------------------------------------------------------

// Derived from exact CSS Color 4 chromaticities with D65 white (0.3127, 0.3290),
// and reconciled with Björn Ottosson's OKLab sRGB<->LMS matrices so sRGB<->OKLab
// remains bit-identical to the legacy `oklab.rs` implementation.

const SRGB_TO_XYZ: [[f64; 3]; 3] = [
    [
        0.412_390_799_265_959,
        0.357_584_339_383_878,
        0.180_480_788_401_834,
    ],
    [
        0.212_639_005_871_510,
        0.715_168_678_767_756,
        0.072_192_315_360_734,
    ],
    [
        0.019_330_818_715_592,
        0.119_194_779_794_626,
        0.950_532_152_249_661,
    ],
];

const XYZ_TO_SRGB: [[f64; 3]; 3] = [
    [
        3.240_969_941_904_523,
        -1.537_383_177_570_094,
        -0.498_610_760_293_003,
    ],
    [
        -0.969_243_636_280_880,
        1.875_967_501_507_72,
        0.041_555_057_407_176,
    ],
    [
        0.055_630_079_696_994,
        -0.203_976_958_888_976,
        1.056_971_514_242_878,
    ],
];

const P3_TO_XYZ: [[f64; 3]; 3] = [
    [
        0.486_570_948_648_216,
        0.265_667_693_169_093,
        0.198_217_285_234_362,
    ],
    [
        0.228_974_564_069_749,
        0.691_738_521_836_506,
        0.079_286_914_093_745,
    ],
    [0.0, 0.045_113_381_858_903, 1.043_944_368_900_976],
];

const XYZ_TO_P3: [[f64; 3]; 3] = [
    [
        2.493_496_911_941_426,
        -0.931_383_617_919_124,
        -0.402_710_784_450_717,
    ],
    [
        -0.829_488_969_561_575,
        1.762_664_060_318_347,
        0.023_624_685_841_944,
    ],
    [
        0.035_845_830_243_784,
        -0.076_172_389_268_042,
        0.956_884_524_007_687,
    ],
];

const REC2020_TO_XYZ: [[f64; 3]; 3] = [
    [
        0.636_958_048_301_291,
        0.144_616_903_586_208,
        0.168_880_975_164_172,
    ],
    [
        0.262_700_212_011_267,
        0.677_998_071_518_871,
        0.059_301_716_469_862,
    ],
    [0.0, 0.028_072_693_049_087, 1.060_985_057_710_791],
];

const XYZ_TO_REC2020: [[f64; 3]; 3] = [
    [
        1.716_651_187_971_268,
        -0.355_670_783_776_392,
        -0.253_366_281_373_660,
    ],
    [
        -0.666_684_351_832_489,
        1.616_481_236_634_939,
        0.015_768_545_813_911,
    ],
    [
        0.017_639_857_445_311,
        -0.042_770_613_257_809,
        0.942_103_121_235_474,
    ],
];

const XYZ_TO_LMS: [[f64; 3]; 3] = [
    [
        0.819_022_443_216_432,
        0.361_906_256_280_122,
        -0.128_873_782_612_164,
    ],
    [
        0.032_983_667_198_027,
        0.929_286_846_896_555,
        0.036_144_668_169_998,
    ],
    [
        0.048_177_199_566_046,
        0.264_239_524_944_228,
        0.633_547_825_813_694,
    ],
];

const LMS_TO_XYZ: [[f64; 3]; 3] = [
    [
        1.226_879_873_546_333,
        -0.557_814_996_810_537,
        0.281_391_050_315_876,
    ],
    [
        -0.040_575_762_810_129,
        1.112_286_829_502_324,
        -0.071_711_066_692_195,
    ],
    [
        -0.076_372_949_562_840,
        -0.421_493_324_156_638,
        1.586_924_024_479_357,
    ],
];

const SRGB_TO_LMS: [[f64; 3]; 3] = [
    [0.412_221_470_8, 0.536_332_536_3, 0.051_445_992_9],
    [0.211_903_498_2, 0.680_699_545_1, 0.107_396_956_6],
    [0.088_302_461_9, 0.281_718_837_6, 0.629_978_700_5],
];

const LMS_TO_SRGB: [[f64; 3]; 3] = [
    [4.076_741_662_1, -3.307_711_591_3, 0.230_969_929_2],
    [-1.268_438_004_6, 2.609_757_401_1, -0.341_319_396_5],
    [-0.004_196_086_3, -0.703_418_614_7, 1.707_614_701_0],
];

const P3_TO_LMS: [[f64; 3]; 3] = [
    [
        0.481_379_854_425_855,
        0.462_118_369_739_036,
        0.056_501_775_835_110,
    ],
    [
        0.228_831_944_902_331,
        0.653_216_812_828_404,
        0.117_951_242_169_265,
    ],
    [
        0.083_945_755_730_168,
        0.224_165_268_859_570,
        0.691_888_975_410_263,
    ],
];

const LMS_TO_P3: [[f64; 3]; 3] = [
    [
        3.127_768_987_206_061,
        -2.257_135_796_195_498,
        0.129_366_808_989_437,
    ],
    [
        -1.091_009_047_849_444,
        2.413_331_758_671_875,
        -0.322_322_710_822_431,
    ],
    [
        -0.026_010_813_013_223,
        -0.508_041_325_895_717,
        1.534_052_138_908_94,
    ],
];

const REC2020_TO_LMS: [[f64; 3]; 3] = [
    [
        0.616_755_787_199_085,
        0.360_198_399_392_762,
        0.023_045_813_408_152,
    ],
    [
        0.265_133_063_983_281,
        0.635_839_364_077_710,
        0.099_027_571_839_008,
    ],
    [
        0.100_102_634_232_816,
        0.203_906_519_401_930,
        0.695_990_846_365_254,
    ],
];

const LMS_TO_REC2020: [[f64; 3]; 3] = [
    [
        2.139_906_736_010_63,
        -1.246_389_509_210_858,
        0.106_482_773_200_228,
    ],
    [
        -0.884_735_862_870_412,
        2.163_230_982_445_526,
        -0.278_495_119_575_114,
    ],
    [
        -0.048_573_757_830_441,
        -0.454_503_143_108_876,
        1.503_076_900_939_317,
    ],
];

#[inline]
fn mul3(matrix: &[[f64; 3]; 3], [x, y, z]: [f64; 3]) -> [f64; 3] {
    [
        matrix[0][0] * x + matrix[0][1] * y + matrix[0][2] * z,
        matrix[1][0] * x + matrix[1][1] * y + matrix[1][2] * z,
        matrix[2][0] * x + matrix[2][1] * y + matrix[2][2] * z,
    ]
}

impl Gamut {
    const fn to_xyz_matrix(self) -> &'static [[f64; 3]; 3] {
        match self {
            Self::Srgb => &SRGB_TO_XYZ,
            Self::DisplayP3 => &P3_TO_XYZ,
            Self::Rec2020 => &REC2020_TO_XYZ,
        }
    }

    const fn xyz_to_rgb_matrix(self) -> &'static [[f64; 3]; 3] {
        match self {
            Self::Srgb => &XYZ_TO_SRGB,
            Self::DisplayP3 => &XYZ_TO_P3,
            Self::Rec2020 => &XYZ_TO_REC2020,
        }
    }

    const fn to_lms_matrix(self) -> &'static [[f64; 3]; 3] {
        match self {
            Self::Srgb => &SRGB_TO_LMS,
            Self::DisplayP3 => &P3_TO_LMS,
            Self::Rec2020 => &REC2020_TO_LMS,
        }
    }

    const fn lms_to_rgb_matrix(self) -> &'static [[f64; 3]; 3] {
        match self {
            Self::Srgb => &LMS_TO_SRGB,
            Self::DisplayP3 => &LMS_TO_P3,
            Self::Rec2020 => &LMS_TO_REC2020,
        }
    }
}

/// Converts linear RGB in `gamut` to CIE XYZ (D65).
#[must_use]
pub fn linear_rgb_to_xyz(gamut: Gamut, rgb: [f64; 3]) -> [f64; 3] {
    mul3(gamut.to_xyz_matrix(), rgb)
}

/// Converts CIE XYZ (D65) to linear RGB in `gamut` without gamut clipping.
#[must_use]
pub fn xyz_to_linear_rgb(gamut: Gamut, xyz: [f64; 3]) -> [f64; 3] {
    mul3(gamut.xyz_to_rgb_matrix(), xyz)
}

/// Converts linear RGB from `from` gamut to `to` gamut via CIE XYZ (D65).
#[must_use]
pub fn convert_linear_rgb(from: Gamut, to: Gamut, rgb: [f64; 3]) -> [f64; 3] {
    if from == to {
        return rgb;
    }
    xyz_to_linear_rgb(to, linear_rgb_to_xyz(from, rgb))
}

/// Converts CIE XYZ (D65) to OKLab without gamut clipping.
#[must_use]
pub fn xyz_to_oklab(xyz: [f64; 3]) -> Oklab {
    let [long, medium, short] = mul3(&XYZ_TO_LMS, xyz).map(f64::cbrt);
    lms_cbrt_to_oklab([long, medium, short])
}

/// Converts OKLab to CIE XYZ (D65) without gamut clipping.
#[must_use]
pub fn oklab_to_xyz(lab: Oklab) -> [f64; 3] {
    mul3(&LMS_TO_XYZ, oklab_to_lms(lab))
}

#[inline]
fn lms_cbrt_to_oklab([long, medium, short]: [f64; 3]) -> Oklab {
    Oklab {
        l: 0.210_454_255_3 * long + 0.793_617_785_0 * medium - 0.004_072_046_8 * short,
        a: 1.977_998_495_1 * long - 2.428_592_205_0 * medium + 0.450_593_709_9 * short,
        b: 0.025_904_037_1 * long + 0.782_771_766_2 * medium - 0.808_675_766_0 * short,
    }
}

#[inline]
fn oklab_to_lms(Oklab { l, a, b }: Oklab) -> [f64; 3] {
    [
        (l + 0.396_337_777_4 * a + 0.215_803_757_3 * b).powi(3),
        (l - 0.105_561_345_8 * a - 0.063_854_172_8 * b).powi(3),
        (l - 0.089_484_177_5 * a - 1.291_485_548_0 * b).powi(3),
    ]
}

/// Converts linear RGB in `gamut` directly to OKLab without gamut clipping.
#[must_use]
pub fn linear_rgb_to_oklab(gamut: Gamut, rgb: [f64; 3]) -> Oklab {
    let [long, medium, short] = mul3(gamut.to_lms_matrix(), rgb).map(f64::cbrt);
    lms_cbrt_to_oklab([long, medium, short])
}

/// Converts OKLab directly to linear RGB in `gamut` without gamut clipping.
#[must_use]
pub fn oklab_to_linear_rgb(gamut: Gamut, lab: Oklab) -> [f64; 3] {
    mul3(gamut.lms_to_rgb_matrix(), oklab_to_lms(lab))
}

/// Converts linear sRGB coordinates to OKLab without gamut clipping.
#[must_use]
pub fn linear_srgb_to_oklab([red, green, blue]: [f64; 3]) -> [f64; 3] {
    let Oklab { l, a, b } = linear_rgb_to_oklab(Gamut::Srgb, [red, green, blue]);
    [l, a, b]
}

/// Converts OKLab coordinates to linear sRGB without gamut clipping.
#[must_use]
pub fn oklab_to_linear_srgb([lightness, green_red, blue_yellow]: [f64; 3]) -> [f64; 3] {
    oklab_to_linear_rgb(
        Gamut::Srgb,
        Oklab {
            l: lightness,
            a: green_red,
            b: blue_yellow,
        },
    )
}

/// Converts a straight linear RGB stop to the Lab coordinates used for polar interpolation.
///
/// Classifies powerless/achromatic hues once in `f64` before alpha weighting so CPU and GPU
/// renderers agree on exact zero axes at the cutoff.
#[must_use]
pub fn oklch_gradient_stop(rgb: [f32; 3]) -> [f32; 3] {
    let [l, a, b] = linear_srgb_to_oklab(rgb.map(f64::from));
    if a.hypot(b) <= 1e-4 {
        [l as f32, 0.0, 0.0]
    } else {
        [l as f32, a as f32, b as f32]
    }
}

impl Oklab {
    /// Constructs an [`Oklab`] triplet from `(l, a, b)` coordinates.
    #[must_use]
    pub const fn new(l: f64, a: f64, b: f64) -> Self {
        Self { l, a, b }
    }

    /// Converts Cartesian OKLab into polar [`Oklch`]. Achromatic colors (`C < 1e-7`) zero hue.
    #[must_use]
    pub fn to_oklch(self) -> Oklch {
        let c = self.a.hypot(self.b);
        if c < 1e-7 {
            Oklch {
                l: self.l,
                c: 0.0,
                h: 0.0,
            }
        } else {
            Oklch {
                l: self.l,
                c,
                h: self.b.atan2(self.a).to_degrees().rem_euclid(360.0),
            }
        }
    }
}

impl Oklch {
    /// Constructs an [`Oklch`] color with hue normalized into `[0.0, 360.0)` and non-negative chroma.
    #[must_use]
    pub fn new(l: f64, c: f64, h_deg: f64) -> Self {
        let h = if h_deg.is_finite() {
            h_deg.rem_euclid(360.0)
        } else {
            0.0
        };
        Self {
            l: if l.is_finite() { l } else { 0.0 },
            c: if c.is_finite() { c.max(0.0) } else { 0.0 },
            h,
        }
    }

    /// Constructs an [`Oklch`] color from a hue angle in radians.
    #[must_use]
    pub fn from_radians(l: f64, c: f64, h_rad: f64) -> Self {
        Self::new(l, c, h_rad.to_degrees())
    }

    /// Returns the hue angle in radians.
    #[must_use]
    pub fn hue_radians(self) -> f64 {
        self.h.to_radians()
    }

    /// Converts polar OKLCH to Cartesian [`Oklab`].
    #[must_use]
    pub fn to_oklab(self) -> Oklab {
        let (sin_h, cos_h) = self.hue_radians().sin_cos();
        Oklab {
            l: self.l,
            a: self.c * cos_h,
            b: self.c * sin_h,
        }
    }

    /// Converts a linear sRGB [`Color`] (ignoring alpha) into [`Oklch`].
    #[must_use]
    pub fn from_color(color: Color) -> Self {
        Self::from_linear_rgb(Gamut::Srgb, [color.r, color.g, color.b].map(f64::from))
    }

    /// Converts linear RGB in `gamut` into [`Oklch`].
    #[must_use]
    pub fn from_linear_rgb(gamut: Gamut, rgb: [f64; 3]) -> Self {
        linear_rgb_to_oklab(gamut, rgb).to_oklch()
    }

    /// Converts to linear RGB in `gamut` without clipping.
    #[must_use]
    pub fn to_linear_rgb(self, gamut: Gamut) -> [f64; 3] {
        oklab_to_linear_rgb(gamut, self.to_oklab())
    }

    /// Maps into `gamut` via analytic Halley chroma projection and returns a linear sRGB [`Color`].
    #[must_use]
    pub fn to_color_in_gamut(self, gamut: Gamut, alpha: f32) -> Color {
        let mapped = map_to_gamut(self, gamut);
        let rgb = if gamut == Gamut::Srgb {
            mapped.to_linear_rgb(Gamut::Srgb).map(|v| v.clamp(0.0, 1.0))
        } else {
            let in_gamut_rgb = mapped.to_linear_rgb(gamut).map(|v| v.clamp(0.0, 1.0));
            convert_linear_rgb(gamut, Gamut::Srgb, in_gamut_rgb)
        };
        Color::from_linear(rgb[0] as f32, rgb[1] as f32, rgb[2] as f32, alpha)
    }
}

// ---------------------------------------------------------------------------
// Generalized Analytic Cubic + Halley Gamut Cusp & Boundary Solver
// ---------------------------------------------------------------------------

/// Returns whether linear RGB coordinates fit inside the `[0, 1]^3` cube (with tiny rounding slack).
#[must_use]
pub fn in_gamut(rgb: [f64; 3]) -> bool {
    const EPS: f64 = 1e-7;
    rgb.into_iter()
        .all(|c| c.is_finite() && (-EPS..=1.0 + EPS).contains(&c))
}

/// Returns whether an [`Oklch`] color lies inside the unit cube of `gamut`.
#[must_use]
pub fn oklch_in_gamut(oklch: Oklch, gamut: Gamut) -> bool {
    in_gamut(oklch.to_linear_rgb(gamut))
}

#[inline]
fn cone_slopes(cos_h: f64, sin_h: f64) -> [f64; 3] {
    [
        0.396_337_777_4 * cos_h + 0.215_803_757_3 * sin_h,
        -0.105_561_345_8 * cos_h - 0.063_854_172_8 * sin_h,
        -0.089_484_177_5 * cos_h - 1.291_485_548_0 * sin_h,
    ]
}

/// All distinct non-negative real roots `S` of
/// `w0*(1 + kl*S)^3 + w1*(1 + km*S)^3 + w2*(1 + ks*S)^3 = rhs`,
/// seeded analytically via the depressed cubic formula (+ local extrema for near-tangent
/// double roots) and refined with Halley / damped Newton iterations.
fn solve_channel_roots(
    [w0, w1, w2]: [f64; 3],
    [kl, km, ks]: [f64; 3],
    rhs: f64,
) -> ([f64; 3], usize) {
    let eval = |s: f64| {
        let ul = 1.0 + kl * s;
        let um = 1.0 + km * s;
        let us = 1.0 + ks * s;
        let f = w0 * ul * ul * ul + w1 * um * um * um + w2 * us * us * us - rhs;
        let df = 3.0 * (w0 * kl * ul * ul + w1 * km * um * um + w2 * ks * us * us);
        let ddf = 6.0 * (w0 * kl * kl * ul + w1 * km * km * um + w2 * ks * ks * us);
        (f, df, ddf)
    };

    let a3 = w0 * kl.powi(3) + w1 * km.powi(3) + w2 * ks.powi(3);
    let a2 = 3.0 * (w0 * kl.powi(2) + w1 * km.powi(2) + w2 * ks.powi(2));
    let a1 = 3.0 * (w0 * kl + w1 * km + w2 * ks);
    let a0 = (w0 + w1 + w2) - rhs;
    let scale = a3
        .abs()
        .max(a2.abs())
        .max(a1.abs())
        .max(a0.abs())
        .max(1e-30);

    let mut seeds = [f64::NAN; 10];
    let mut seed_count = 0usize;
    let mut push = |val: f64| {
        if val.is_finite() && seed_count < seeds.len() {
            seeds[seed_count] = val;
            seed_count += 1;
        }
    };

    if a3.abs() > 1e-12 * scale {
        let b = a2 / a3;
        let c = a1 / a3;
        let d = a0 / a3;
        let p = c - b * b / 3.0;
        let q = (2.0 * b * b * b) / 27.0 - (b * c) / 3.0 + d;
        let disc = 0.25 * q * q + (p * p * p) / 27.0;
        if disc > 0.0 {
            let sq = disc.sqrt();
            let u = (-0.5 * q + sq).cbrt();
            let v = (-0.5 * q - sq).cbrt();
            push(u + v - b / 3.0);
            // Also seed local extrema of f'(s) so grazing/near-double roots aren't missed.
            let ext_disc = a2 * a2 - 3.0 * a3 * a1;
            if ext_disc >= 0.0 {
                let sq_ext = ext_disc.sqrt();
                push((-a2 - sq_ext) / (3.0 * a3));
                push((-a2 + sq_ext) / (3.0 * a3));
            }
        } else {
            let r = (-p / 3.0).max(0.0).sqrt();
            if r > 0.0 {
                let cos_arg = (-0.5 * q / (r * r * r)).clamp(-1.0, 1.0);
                let phi = cos_arg.acos();
                let shift = b / 3.0;
                for k in 0..3 {
                    let angle = (phi + std::f64::consts::TAU * f64::from(k)) / 3.0;
                    push(2.0 * r * angle.cos() - shift);
                }
            } else {
                push(-b / 3.0);
            }
        }
    }
    if a2.abs() > 1e-12 * scale {
        let disc = a1 * a1 - 4.0 * a2 * a0;
        if disc >= 0.0 {
            let sq = disc.sqrt();
            push((-a1 - sq) / (2.0 * a2));
            push((-a1 + sq) / (2.0 * a2));
        }
    }
    if a1.abs() > 1e-12 * scale {
        push(-a0 / a1);
    }

    let residual_tol = 1e-8 * rhs.abs().max(1.0);
    let mut roots = [(0.0_f64, f64::INFINITY); 3];
    let mut root_count = 0usize;

    for mut s in seeds.into_iter().take(seed_count) {
        if !(s >= -1e-6 && s.is_finite()) {
            continue;
        }
        s = s.max(0.0);
        for _ in 0..6 {
            let (f, df, ddf) = eval(s);
            if f.abs() <= 1e-15 * scale {
                break;
            }
            let denom = df * df - 0.5 * f * ddf;
            let next = if denom.abs() > 1e-30 {
                s - (f * df) / denom
            } else if df.abs() > 1e-30 {
                s - f / df
            } else {
                break;
            };
            if next.is_finite() {
                s = next;
            } else {
                break;
            }
        }
        if !s.is_finite() || s < -1e-12 {
            continue;
        }
        let s = s.max(0.0);
        let (f, _, _) = eval(s);
        let abs_f = f.abs();
        if abs_f >= residual_tol {
            continue;
        }
        let dedup_tol = 1e-9 * s.max(1.0);
        if let Some(existing) = roots[..root_count]
            .iter_mut()
            .find(|(r, _)| (*r - s).abs() <= dedup_tol)
        {
            if abs_f < existing.1 {
                *existing = (s, abs_f);
            }
        } else if root_count < roots.len() {
            roots[root_count] = (s, abs_f);
            root_count += 1;
        }
    }
    let out = [roots[0].0, roots[1].0, roots[2].0];
    (out, root_count)
}

/// Evaluates all feasible in-gamut `S = C / L` closed intervals for `(gamut, lightness, cos_h, sin_h)`.
///
/// Collects all non-negative roots across all 6 cubic channel faces (`R_i = 0` and `R_i = 1`),
/// sorts them, and checks every open interval midpoint so non-convex gamut re-entry islands
/// (such as near sRGB blue at `L ≈ 0.45, h ≈ 264.1°`) are captured exactly.
fn feasible_s_intervals(
    gamut: Gamut,
    lightness: f64,
    cos_h: f64,
    sin_h: f64,
) -> ([(f64, f64); 10], usize) {
    let k = cone_slopes(cos_h, sin_h);
    let m = gamut.lms_to_rgb_matrix();
    let l3 = lightness * lightness * lightness;
    let rhs_hi = l3.recip();

    let mut points = [0.0_f64; 20];
    let mut point_count = 1usize; // points[0] = 0.0
    for &row in m {
        for rhs in [0.0, rhs_hi] {
            let (roots, count) = solve_channel_roots(row, k, rhs);
            for &r in &roots[..count] {
                if r > 0.0 && point_count < points.len() {
                    points[point_count] = r;
                    point_count += 1;
                }
            }
        }
    }
    points[..point_count].sort_by(f64::total_cmp);

    // Deduplicate near-identical breakpoints.
    let mut unique = [0.0_f64; 20];
    let mut unique_count = 0usize;
    for &p in &points[..point_count] {
        if unique_count == 0 || (p - unique[unique_count - 1]).abs() > 1e-11 * p.max(1.0) {
            unique[unique_count] = p;
            unique_count += 1;
        }
    }

    let eval_rgb = |s: f64| {
        let ul = (1.0 + k[0] * s).powi(3);
        let um = (1.0 + k[1] * s).powi(3);
        let us = (1.0 + k[2] * s).powi(3);
        [
            l3 * (m[0][0] * ul + m[0][1] * um + m[0][2] * us),
            l3 * (m[1][0] * ul + m[1][1] * um + m[1][2] * us),
            l3 * (m[2][0] * ul + m[2][1] * um + m[2][2] * us),
        ]
    };

    let mut intervals = [(0.0_f64, 0.0_f64); 10];
    let mut count = 0usize;
    for pair in unique[..unique_count].windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let mid = f64::midpoint(a, b);
        let rgb = eval_rgb(mid);
        if rgb
            .into_iter()
            .all(|ch| ch.is_finite() && (0.0..=1.0).contains(&ch))
        {
            if count > 0 && (intervals[count - 1].1 - a).abs() <= 1e-11 * a.max(1.0) {
                intervals[count - 1].1 = b;
            } else if count < intervals.len() {
                intervals[count] = (a, b);
                count += 1;
            }
        }
    }
    (intervals, count)
}

/// Computes the exact maximum-chroma cusp `(L_cusp, C_cusp)` of `gamut` along unit hue vector `(cos_h, sin_h)`.
///
/// Works identically for sRGB, Display P3, and Rec. 2020 without gamut-specific polynomial tables,
/// evaluating all valid positive roots of the 3 lower-face channel cubics to handle non-convex
/// constant-hue slices accurately.
#[must_use]
pub fn gamut_cusp(gamut: Gamut, cos_h: f64, sin_h: f64) -> GamutCusp {
    let norm = cos_h.hypot(sin_h);
    if !norm.is_finite() || norm <= 0.0 {
        return GamutCusp { l: 0.5, c: 0.0 };
    }
    let (cos_h, sin_h) = (cos_h / norm, sin_h / norm);
    let k = cone_slopes(cos_h, sin_h);
    let m = gamut.lms_to_rgb_matrix();

    let mut best: Option<GamutCusp> = None;
    for &row in m {
        let (roots, count) = solve_channel_roots(row, k, 0.0);
        for &s in &roots[..count] {
            if s <= 1e-15 {
                continue;
            }
            let ul = (1.0 + k[0] * s).powi(3);
            let um = (1.0 + k[1] * s).powi(3);
            let us = (1.0 + k[2] * s).powi(3);
            let f = [
                m[0][0] * ul + m[0][1] * um + m[0][2] * us,
                m[1][0] * ul + m[1][1] * um + m[1][2] * us,
                m[2][0] * ul + m[2][1] * um + m[2][2] * us,
            ];
            let peak = f[0].max(f[1]).max(f[2]);
            if !peak.is_finite() || peak <= 0.0 {
                continue;
            }
            // Reject roots where another linear RGB channel is still negative.
            if f.into_iter().any(|ch| ch < -1e-9 * peak) {
                continue;
            }
            let l = peak.cbrt().recip();
            let c = s * l;
            if l.is_finite() && c.is_finite() && best.is_none_or(|cur| c > cur.c) {
                best = Some(GamutCusp { l, c });
            }
        }
    }
    best.unwrap_or(GamutCusp { l: 0.5, c: 0.0 })
}

/// Computes the largest feasible in-gamut OKLCH chroma at `lightness` along `(cos_h, sin_h)`.
///
/// Solves all 6 linear RGB face cubics (`0` and `1` boundaries) and evaluates every in-gamut
/// interval between consecutive roots, correctly returning the true maximum feasible chroma even
/// when non-convex OKLCH slices re-enter the RGB cube (such as near sRGB blue around `h ≈ 264.1°`).
#[must_use]
pub fn max_chroma(gamut: Gamut, lightness: f64, cos_h: f64, sin_h: f64) -> f64 {
    if !lightness.is_finite() || lightness <= 0.0 || lightness >= 1.0 {
        return 0.0;
    }
    let norm = cos_h.hypot(sin_h);
    if !norm.is_finite() || norm <= 0.0 {
        return 0.0;
    }
    let (cos_h, sin_h) = (cos_h / norm, sin_h / norm);
    let (intervals, count) = feasible_s_intervals(gamut, lightness, cos_h, sin_h);
    if count == 0 {
        return 0.0;
    }
    (intervals[count - 1].1 * lightness).max(0.0)
}

/// Maps an [`Oklch`] color into `gamut` by projecting chroma monotonically onto the largest
/// feasible chroma `<= oklch.c` while preserving lightness `L` and hue `h` (zero black-clipped
/// voids, exact preservation of strictly in-gamut inputs, and guaranteed monotonicity across
/// non-convex gamut re-entry regions).
#[must_use]
pub fn map_to_gamut(oklch: Oklch, gamut: Gamut) -> Oklch {
    let l = if oklch.l.is_finite() {
        oklch.l.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let h = if oklch.h.is_finite() {
        oklch.h.rem_euclid(360.0)
    } else {
        0.0
    };
    if l <= 0.0 || l >= 1.0 || !oklch.c.is_finite() || oklch.c <= 0.0 {
        return Oklch { l, c: 0.0, h };
    }
    let (sin_h, cos_h) = h.to_radians().sin_cos();
    let (intervals, count) = feasible_s_intervals(gamut, l, cos_h, sin_h);
    let mut mapped_c = 0.0_f64;
    for &(lo, hi) in &intervals[..count] {
        let lo_c = lo * l;
        let hi_c = hi * l;
        if oklch.c < lo_c {
            break;
        }
        if oklch.c <= hi_c {
            mapped_c = oklch.c;
            break;
        }
        mapped_c = hi_c;
    }
    Oklch { l, c: mapped_c, h }
}

// ---------------------------------------------------------------------------
// WCAG 2.1 + APCA 0.0.98G-4g Contrast SSOT
// ---------------------------------------------------------------------------

fn finite_rgb(color: Color) -> Option<[f64; 3]> {
    let rgb = [color.r, color.g, color.b].map(f64::from);
    rgb.into_iter().all(f64::is_finite).then_some(rgb)
}

fn finite_alpha(color: Color) -> Option<f64> {
    let a = f64::from(color.a);
    a.is_finite().then_some(a.clamp(0.0, 1.0))
}

#[inline]
fn composite_over_linear(fg: [f64; 3], alpha: f64, bg: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| fg[i] * alpha + bg[i] * (1.0 - alpha))
}

#[inline]
fn sanitize_linear_channel(v: f64) -> f64 {
    if v.is_finite() {
        v
    } else if v.is_infinite() && v.is_sign_positive() {
        1.0
    } else {
        0.0
    }
}

#[inline]
fn sanitize_unit_channel(v: f64) -> f64 {
    sanitize_linear_channel(v).clamp(0.0, 1.0)
}

fn weighted_luminance(rgb: [f64; 3], weights: [f64; 3]) -> f64 {
    rgb[0] * weights[0] + rgb[1] * weights[1] + rgb[2] * weights[2]
}

fn linear_to_srgb_f64(linear: f64) -> f64 {
    if linear <= 0.003_130_8 {
        12.92 * linear
    } else {
        1.055 * linear.powf(1.0 / 2.4) - 0.055
    }
}

/// Computes the WCAG 2.1 contrast ratio in `1.0..=21.0` for two opaque linear RGB triples.
///
/// Preserves extended linear wide-gamut channel contributions during luminance weighting,
/// sanitizes non-finite inputs, and clamps relative luminance into `0.0..=1.0`.
#[must_use]
pub fn wcag_contrast_ratio(foreground_rgb: [f64; 3], background_rgb: [f64; 3]) -> f64 {
    let fg_y = weighted_luminance(
        foreground_rgb.map(sanitize_linear_channel),
        [0.2126, 0.7152, 0.0722],
    )
    .clamp(0.0, 1.0);
    let bg_y = weighted_luminance(
        background_rgb.map(sanitize_linear_channel),
        [0.2126, 0.7152, 0.0722],
    )
    .clamp(0.0, 1.0);
    (fg_y.max(bg_y) + 0.05) / (fg_y.min(bg_y) + 0.05)
}

/// Computes the signed APCA `0.0.98G-4g` lightness contrast `Lc` (`[-107.88, +106.04]`)
/// for two opaque linear sRGB triples (sanitizing negative and non-finite inputs).
#[must_use]
pub fn apca_lc(foreground_rgb: [f64; 3], background_rgb: [f64; 3]) -> f64 {
    let soft_luminance = |linear: [f64; 3]| {
        let apca_rgb = linear.map(|v| linear_to_srgb_f64(sanitize_unit_channel(v)).powf(2.4));
        let y = weighted_luminance(apca_rgb, [0.212_672_9, 0.715_152_2, 0.072_175]).clamp(0.0, 1.0);
        y + (0.022 - y).max(0.0).powf(1.414)
    };
    let fg_y = soft_luminance(foreground_rgb);
    let bg_y = soft_luminance(background_rgb);
    if (bg_y - fg_y).abs() < 0.0005 {
        return 0.0;
    }
    let difference = if bg_y > fg_y {
        bg_y.powf(0.56) - fg_y.powf(0.57)
    } else {
        bg_y.powf(0.65) - fg_y.powf(0.62)
    };
    let scaled = 1.14 * difference;
    if scaled.abs() < 0.1 {
        0.0
    } else {
        100.0 * (scaled - 0.027_f64.copysign(scaled))
    }
}

impl WcagGrade {
    /// Classifies a WCAG 2.1 contrast ratio.
    #[must_use]
    pub fn from_ratio(ratio: f64) -> Self {
        if ratio >= 7.0 {
            Self::Aaa
        } else if ratio >= 4.5 {
            Self::Aa
        } else if ratio >= 3.0 {
            Self::AaLarge
        } else {
            Self::Fail
        }
    }
}

impl ApcaLevel {
    /// Classifies a signed APCA `Lc` value by its absolute magnitude.
    #[must_use]
    pub fn from_lc(lc: f64) -> Self {
        let mag = lc.abs();
        if mag >= 90.0 {
            Self::Fluent
        } else if mag >= 75.0 {
            Self::Body
        } else if mag >= 60.0 {
            Self::Large
        } else if mag >= 45.0 {
            Self::Spot
        } else {
            Self::Fail
        }
    }
}

/// Measures WCAG 2.1 contrast ratio and signed APCA `Lc`, compositing translucent layers over `surface`.
///
/// Preserves extended linear wide-gamut channels during alpha compositing before evaluating
/// luminance. Returns `None` when any active color has non-finite components or when the resolved
/// final background remains translucent (i.e. `background.a < 1.0` without an opaque finite `surface`).
#[must_use]
pub fn measure_contrast(
    foreground: Color,
    background: Color,
    surface: Option<Color>,
) -> Option<ContrastReport> {
    let fg_rgb = finite_rgb(foreground)?;
    let fg_a = finite_alpha(foreground)?;
    let bg_rgb = finite_rgb(background)?;
    let bg_a = finite_alpha(background)?;
    let background_rgb = if bg_a >= 1.0 {
        bg_rgb
    } else {
        let backing = surface?;
        let surface_rgb = finite_rgb(backing)?;
        let surface_a = finite_alpha(backing)?;
        if surface_a < 1.0 {
            return None;
        }
        composite_over_linear(bg_rgb, bg_a, surface_rgb)
    };
    let foreground_rgb = composite_over_linear(fg_rgb, fg_a, background_rgb);
    let wcag_ratio = wcag_contrast_ratio(foreground_rgb, background_rgb);
    let apca_lc = apca_lc(foreground_rgb, background_rgb);
    Some(ContrastReport {
        wcag_ratio,
        wcag_grade: WcagGrade::from_ratio(wcag_ratio),
        apca_lc,
        apca_level: ApcaLevel::from_lc(apca_lc),
    })
}

/// Finds the nearest OKLCH lightness adjustment in `gamut` that satisfies both `min_wcag_ratio`
/// and optional `min_apca_lc` against `background` (preserving hue and projecting chroma via
/// [`map_to_gamut`]).
#[must_use]
pub fn suggest_contrast_lightness(
    foreground: Color,
    background: Color,
    surface: Option<Color>,
    gamut: Gamut,
    min_wcag_ratio: f64,
    min_apca_lc: Option<f64>,
) -> Option<Oklch> {
    let original = Oklch::from_color(foreground);
    let alpha = foreground.a;
    let passes = |candidate: Oklch| {
        let color = candidate.to_color_in_gamut(gamut, alpha);
        measure_contrast(color, background, surface).is_some_and(|report| {
            report.wcag_ratio >= min_wcag_ratio
                && min_apca_lc.is_none_or(|min| report.apca_lc.abs() >= min)
        })
    };
    let search_toward = |end: f64| -> Option<Oklch> {
        let start = original.l.clamp(0.0, 1.0);
        let initial = map_to_gamut(
            Oklch {
                l: start,
                ..original
            },
            gamut,
        );
        if passes(initial) {
            return Some(initial);
        }
        let mut best = map_to_gamut(Oklch { l: end, ..original }, gamut);
        if !passes(best) {
            return None;
        }
        let mut failing = start;
        for _ in 0..28 {
            let mid = f64::midpoint(failing, best.l);
            let candidate = map_to_gamut(Oklch { l: mid, ..original }, gamut);
            if passes(candidate) {
                best = candidate;
            } else {
                failing = mid;
            }
        }
        Some(best)
    };

    [0.0, 1.0]
        .into_iter()
        .filter_map(search_toward)
        .min_by(|left, right| {
            (left.l - original.l)
                .abs()
                .total_cmp(&(right.l - original.l).abs())
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xyz_and_oklab_round_trip_to_sub_nanometer_precision_across_all_gamuts() {
        let samples = [
            [0.0, 0.0, 0.0],
            [1.0, 1.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.18, 0.52, 0.87],
            [0.91, 0.34, 0.05],
        ];
        for gamut in [Gamut::Srgb, Gamut::DisplayP3, Gamut::Rec2020] {
            for rgb in samples {
                let xyz = linear_rgb_to_xyz(gamut, rgb);
                let back_xyz = xyz_to_linear_rgb(gamut, xyz);
                let lab = linear_rgb_to_oklab(gamut, rgb);
                let back_lab = oklab_to_linear_rgb(gamut, lab);
                let lab_via_xyz = xyz_to_oklab(xyz);
                let xyz_via_lab = oklab_to_xyz(lab);
                for i in 0..3 {
                    assert!(
                        (back_xyz[i] - rgb[i]).abs() < 1e-11,
                        "{gamut:?} xyz round-trip {rgb:?} -> {back_xyz:?}"
                    );
                    assert!(
                        (back_lab[i] - rgb[i]).abs() < 1e-6,
                        "{gamut:?} lab round-trip {rgb:?} -> {back_lab:?}"
                    );
                    assert!(
                        (xyz_via_lab[i] - xyz[i]).abs() < 1e-6,
                        "{gamut:?} lab->xyz mismatch {xyz:?} vs {xyz_via_lab:?}"
                    );
                }
                assert!((lab.l - lab_via_xyz.l).abs() < 1e-11);
                assert!((lab.a - lab_via_xyz.a).abs() < 1e-11);
                assert!((lab.b - lab_via_xyz.b).abs() < 1e-11);
            }
        }
    }

    #[test]
    fn gamut_cusp_and_max_chroma_match_bisection_and_preserve_containment() {
        for deg in (0..360).step_by(5) {
            let (sin_h, cos_h) = f64::from(deg).to_radians().sin_cos();
            let c_srgb = gamut_cusp(Gamut::Srgb, cos_h, sin_h);
            let c_p3 = gamut_cusp(Gamut::DisplayP3, cos_h, sin_h);
            let c_2020 = gamut_cusp(Gamut::Rec2020, cos_h, sin_h);
            for (gamut, cusp) in [
                (Gamut::Srgb, c_srgb),
                (Gamut::DisplayP3, c_p3),
                (Gamut::Rec2020, c_2020),
            ] {
                let rgb = Oklch::new(cusp.l, cusp.c, f64::from(deg)).to_linear_rgb(gamut);
                let min = rgb.into_iter().fold(f64::INFINITY, f64::min);
                let max = rgb.into_iter().fold(f64::NEG_INFINITY, f64::max);
                assert!(
                    min.abs() < 1e-9 && (max - 1.0).abs() < 1e-9,
                    "{gamut:?} deg={deg} cusp={cusp:?} rgb={rgb:?}"
                );
            }
            for step in 1..20 {
                let l = f64::from(step) / 20.0;
                let srgb = max_chroma(Gamut::Srgb, l, cos_h, sin_h);
                let p3 = max_chroma(Gamut::DisplayP3, l, cos_h, sin_h);
                let r2020 = max_chroma(Gamut::Rec2020, l, cos_h, sin_h);
                // Both Display P3 and Rec. 2020 strictly contain sRGB at every hue & lightness.
                assert!(
                    srgb <= p3 + 1e-9 && srgb <= r2020 + 1e-9,
                    "sRGB containment violated at deg={deg}, l={l}: {srgb} / {p3} / {r2020}"
                );
                // Verify analytic max_chroma sits strictly on the gamut cube boundary for all 3 gamuts.
                for (gamut, c_limit) in [
                    (Gamut::Srgb, srgb),
                    (Gamut::DisplayP3, p3),
                    (Gamut::Rec2020, r2020),
                ] {
                    let on_edge = Oklch::new(l, c_limit, f64::from(deg)).to_linear_rgb(gamut);
                    assert!(
                        in_gamut(on_edge),
                        "{gamut:?} boundary out of gamut at deg={deg}, l={l}: {on_edge:?}"
                    );
                    let beyond = Oklch::new(l, c_limit + 1e-4, f64::from(deg)).to_linear_rgb(gamut);
                    assert!(
                        beyond.into_iter().any(|c| !(0.0..=1.0).contains(&c)),
                        "{gamut:?} max_chroma underestimated at deg={deg}, l={l}: {beyond:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn map_to_gamut_eliminates_out_of_gamut_voids_while_preserving_in_gamut_colors() {
        let vivid_p3_green = Oklch::new(0.84, 0.30, 142.0);
        assert!(!oklch_in_gamut(vivid_p3_green, Gamut::Srgb));
        let mapped = map_to_gamut(vivid_p3_green, Gamut::Srgb);
        assert_eq!(mapped.l, vivid_p3_green.l);
        assert_eq!(mapped.h, vivid_p3_green.h);
        assert!(mapped.c > 0.1 && mapped.c < vivid_p3_green.c);
        assert!(oklch_in_gamut(mapped, Gamut::Srgb));

        // Already in-gamut colors pass through untouched.
        let safe = Oklch::new(0.6, 0.08, 250.0);
        assert_eq!(map_to_gamut(safe, Gamut::Srgb), safe);
    }

    #[test]
    fn wcag_and_apca_match_reference_values_and_lightness_suggestion_passes() {
        let dark_on_light = measure_contrast(Color::BLACK, Color::WHITE, None).unwrap();
        assert!((dark_on_light.wcag_ratio - 21.0).abs() < 1e-10);
        assert_eq!(dark_on_light.wcag_grade, WcagGrade::Aaa);
        assert!((dark_on_light.apca_lc - 106.04).abs() < 0.01);
        assert_eq!(dark_on_light.apca_level, ApcaLevel::Fluent);

        let light_on_dark = measure_contrast(Color::WHITE, Color::BLACK, None).unwrap();
        assert!((light_on_dark.wcag_ratio - 21.0).abs() < 1e-10);
        assert!((light_on_dark.apca_lc - (-107.88)).abs() < 0.01);
        assert_eq!(light_on_dark.apca_level, ApcaLevel::Fluent);

        // Low-contrast blue on light gray gets a passing lightness suggestion.
        let low_fg = Color::from_srgb8(130, 160, 220, 255);
        let bg = Color::from_srgb8(245, 246, 248, 255);
        let before = measure_contrast(low_fg, bg, None).unwrap();
        assert!(before.wcag_ratio < 4.5);
        let suggested =
            suggest_contrast_lightness(low_fg, bg, None, Gamut::Srgb, 4.5, Some(60.0)).unwrap();
        let fixed = suggested.to_color_in_gamut(Gamut::Srgb, 1.0);
        let after = measure_contrast(fixed, bg, None).unwrap();
        assert!(after.wcag_ratio >= 4.5);
        assert!(after.apca_lc.abs() >= 60.0);
    }

    #[test]
    fn non_convex_blue_gamut_reentry_and_monotonic_mapping_across_all_gamuts() {
        // Dense scan across sRGB blue corner (264.05°..264.25°) where f_R(S) = 0 has multiple
        // positive roots and OKLCH slices can dip out of gamut and re-enter the RGB cube.
        let l = 0.45;
        let mut saw_reentry = false;
        for step in 0..=200 {
            let h = 264.05 + f64::from(step) * 0.001;
            let (sin_h, cos_h) = h.to_radians().sin_cos();
            let (intervals, count) = feasible_s_intervals(Gamut::Srgb, l, cos_h, sin_h);
            assert!(
                count >= 1,
                "expected at least one feasible interval at h={h}"
            );
            if count > 1 {
                saw_reentry = true;
                let neutral_boundary = intervals[0].1 * l;
                let true_max = max_chroma(Gamut::Srgb, l, cos_h, sin_h);
                assert!(
                    true_max > neutral_boundary,
                    "re-entry max_chroma {true_max} must exceed neutral boundary {neutral_boundary} at h={h}"
                );
            }
            // Monotonicity check across C in [0.0, 0.45].
            let mut prev = 0.0_f64;
            for c_step in 0..=450 {
                let c = f64::from(c_step) * 0.001;
                let mapped = map_to_gamut(Oklch::new(l, c, h), Gamut::Srgb);
                assert!(
                    mapped.c >= prev,
                    "non-monotonic map_to_gamut at h={h}, c={c}: {} < {prev}",
                    mapped.c
                );
                assert!(
                    mapped.c <= c + 1e-12,
                    "mapped chroma exceeded input at h={h}, c={c}"
                );
                assert!(
                    oklch_in_gamut(mapped, Gamut::Srgb),
                    "mapped color out of gamut at h={h}, c={c}: {:?}",
                    mapped.to_linear_rgb(Gamut::Srgb)
                );
                prev = mapped.c;
            }
        }
        assert!(
            saw_reentry,
            "expected non-convex gamut re-entry in 264.05°..264.25° at L=0.45"
        );

        // Specific regression: L=0.45, h=264.1°, C=0.31 vs 0.312 vs 0.35.
        let m310 = map_to_gamut(Oklch::new(0.45, 0.310, 264.1), Gamut::Srgb);
        let m312 = map_to_gamut(Oklch::new(0.45, 0.312, 264.1), Gamut::Srgb);
        let m350 = map_to_gamut(Oklch::new(0.45, 0.350, 264.1), Gamut::Srgb);
        assert!(m310.c <= m312.c && m312.c <= m350.c);
        assert!(oklch_in_gamut(m310, Gamut::Srgb));
        assert!(oklch_in_gamut(m312, Gamut::Srgb));
        assert!(oklch_in_gamut(m350, Gamut::Srgb));

        // Monotonicity across all three gamuts and hues.
        for gamut in [Gamut::Srgb, Gamut::DisplayP3, Gamut::Rec2020] {
            for deg in [0.0, 29.2, 109.8, 142.5, 264.1, 328.4] {
                for l in [0.25, 0.45, 0.7, 0.9] {
                    let mut prev = 0.0_f64;
                    for c_step in 0..=60 {
                        let c = f64::from(c_step) * 0.01;
                        let mapped = map_to_gamut(Oklch::new(l, c, deg), gamut);
                        assert!(mapped.c >= prev);
                        assert!(oklch_in_gamut(mapped, gamut));
                        prev = mapped.c;
                    }
                }
            }
        }
    }

    #[test]
    fn measure_contrast_requires_opaque_finite_surface_and_preserves_wide_gamut_compositing() {
        let fg = Color::BLACK;
        let translucent_bg = Color::from_linear(0.5, 0.5, 0.5, 0.5);
        let translucent_surface = Color::from_linear(1.0, 1.0, 1.0, 0.5);
        assert!(measure_contrast(fg, translucent_bg, None).is_none());
        assert!(measure_contrast(fg, translucent_bg, Some(translucent_surface)).is_none());
        assert!(measure_contrast(fg, translucent_bg, Some(Color::WHITE)).is_some());

        // Non-finite inputs return None from measure_contrast.
        let nan_color = Color::from_linear(f32::NAN, 0.0, 0.0, 1.0);
        let inf_color = Color::from_linear(f32::INFINITY, 0.0, 0.0, 1.0);
        assert!(measure_contrast(nan_color, Color::WHITE, None).is_none());
        assert!(measure_contrast(Color::BLACK, inf_color, None).is_none());
        assert!(measure_contrast(fg, translucent_bg, Some(nan_color)).is_none());

        // 50% Display P3 pure red composited over opaque white in extended linear sRGB:
        // P3 red in linear sRGB is [1.22494, -0.04206, -0.01964].
        // Compositing 50% over white preserves extended channels before luminance evaluation,
        // yielding a different (more accurate) result than pre-clamping P3 red to sRGB red [1, 0, 0].
        let p3_red_srgb = convert_linear_rgb(Gamut::DisplayP3, Gamut::Srgb, [1.0, 0.0, 0.0]);
        assert!(p3_red_srgb[0] > 1.2 && p3_red_srgb[1] < 0.0);
        let p3_red_half = Color::from_linear(
            p3_red_srgb[0] as f32,
            p3_red_srgb[1] as f32,
            p3_red_srgb[2] as f32,
            0.5,
        );
        let srgb_red_half = Color::from_linear(1.0, 0.0, 0.0, 0.5);
        let p3_report = measure_contrast(p3_red_half, Color::WHITE, None).unwrap();
        let srgb_report = measure_contrast(srgb_red_half, Color::WHITE, None).unwrap();
        // Physical P3 red has higher CIE Y (0.2290) than sRGB red (0.2126), so 50% over white
        // has higher luminance (0.6145 vs 0.6063) and lower contrast against white.
        assert!(
            p3_report.wcag_ratio < srgb_report.wcag_ratio - 0.01,
            "expected extended P3 compositing to differ from pre-clamped sRGB: p3={p3_report:?}, srgb={srgb_report:?}"
        );
        assert!(
            (p3_report.apca_lc - srgb_report.apca_lc).abs() > 0.5,
            "expected APCA Lc to reflect preserved extended green/blue channels: p3={p3_report:?}, srgb={srgb_report:?}"
        );
    }

    #[test]
    fn wcag_and_apca_sanitize_negative_nan_and_infinite_inputs() {
        let bad_inputs = [
            [-1.0, 0.0, 0.0],
            [-0.235_183_44, 0.0, 0.0], // Would produce Y = -0.05 (divide-by-zero) without clamping
            [f64::NAN, 0.5, 0.5],
            [f64::INFINITY, f64::NEG_INFINITY, 0.0],
            [f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY],
            [10.0, 10.0, 10.0],
        ];
        for fg in bad_inputs {
            for bg in [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0], fg] {
                let cr = wcag_contrast_ratio(fg, bg);
                assert!(
                    cr.is_finite() && (1.0..=21.0).contains(&cr),
                    "WCAG ratio out of bounds for fg={fg:?}, bg={bg:?}: {cr}"
                );
                let lc = apca_lc(fg, bg);
                assert!(
                    lc.is_finite() && (-108.0..=107.0).contains(&lc),
                    "APCA Lc out of bounds for fg={fg:?}, bg={bg:?}: {lc}"
                );
            }
        }
    }
}
