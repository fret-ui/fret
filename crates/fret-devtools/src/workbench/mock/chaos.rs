use std::{fmt, num::ParseIntError, str::FromStr};

use fret_core::{
    ActiveInputDevice, InputEvent, NodeKind, SeatId, UiTree, behaviors::ControllerGlyphFamily,
    layout::Direction,
};
use fret_data::i18n::{InputPrompt, L10nRequest, Localizer};

pub(super) const PROMPT_SEAT: SeatId = SeatId(u32::MAX);

pub(super) const ARABIC_OVERFLOW: &str = "هذا نص عربي طويل لاختبار التفاف السطور وضيق المساحة في الواجهة. \
    يجب أن يبقى النص مقروءًا عندما تتغير أحجام الأزرار والعناوين، حتى داخل اللوحات الضيقة جدًا. \
    تساعد هذه الفقرة على إظهار مشاكل القص والتجاوز واتجاه القراءة من اليمين إلى اليسار.";

/// A copyable encoding of all Chaos Bench switches and the latency in frames.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct ChaosSeed(pub(crate) u64);

impl ChaosSeed {
    /// Restores a seed from its encoded switches and latency.
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    /// Encoded switches and latency for replay.
    pub const fn bits(self) -> u64 {
        self.0
    }
}

impl fmt::Display for ChaosSeed {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for ChaosSeed {
    type Err = ParseIntError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        text.parse().map(Self)
    }
}

/// Input prompt family simulated in a hostless preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChaosGlyphs {
    /// Show keyboard and mouse prompts.
    Keyboard,
    /// Simulate a gamepad with PlayStation glyphs.
    Ps5,
    /// Simulate a gamepad with Xbox glyphs.
    Xbox,
}

impl ChaosGlyphs {
    pub(super) fn sample(self, tree: &mut UiTree) {
        let (device, family) = match self {
            Self::Keyboard => (ActiveInputDevice::Keyboard, ControllerGlyphFamily::Kbm),
            Self::Ps5 => (
                ActiveInputDevice::Gamepad,
                ControllerGlyphFamily::PlayStation,
            ),
            Self::Xbox => (ActiveInputDevice::Gamepad, ControllerGlyphFamily::Xbox),
        };
        let seat = PROMPT_SEAT;
        if device == ActiveInputDevice::Gamepad {
            tree.set_controller_glyph_family_for_seat(seat, family);
        }
        if tree.active_input_device_for_seat(seat) != device {
            // A detached surface samples the prompt device without targeting preview controls.
            let surface = tree.spawn(NodeKind::Box, Default::default());
            let _ = tree.dispatch(
                surface,
                InputEvent::Confirm { device, seat },
                Default::default(),
            );
            let _ = tree.remove_subtree(surface);
        }
    }
}

/// Repeatable faults for a hostless preview. The default accepts writes in the same frame.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChaosBench {
    /// Inject zero-valued numeric fixtures into the preview.
    pub zero_numbers: bool,
    /// Exercise Arabic localization and right-to-left presentation.
    pub arabic_rtl: bool,
    /// Override the active input family for prompt rendering, if supplied.
    pub glyphs: Option<ChaosGlyphs>,
    /// Raise the preview environment's HDR headroom to at least 4.0.
    pub elevated_hdr: bool,
    /// Reject preview writes instead of accepting their proposed values.
    pub reject_writes: bool,
    /// Number of preview frames to delay write settlement.
    pub latency_frames: u32,
}

impl ChaosBench {
    /// Reproduce this configuration in a fresh preview with the same inputs and frame samples.
    pub fn seed(self) -> ChaosSeed {
        let Self {
            zero_numbers,
            arabic_rtl,
            glyphs,
            elevated_hdr,
            reject_writes,
            latency_frames,
        } = self;
        let glyphs = match glyphs {
            None => 0,
            Some(ChaosGlyphs::Keyboard) => 1,
            Some(ChaosGlyphs::Ps5) => 2,
            Some(ChaosGlyphs::Xbox) => 3,
        };
        ChaosSeed(
            u64::from(zero_numbers)
                | u64::from(arabic_rtl) << 1
                | u64::from(elevated_hdr) << 2
                | u64::from(reject_writes) << 3
                | glyphs << 4
                | u64::from(latency_frames) << 6,
        )
    }

    /// Restores the fault switches, glyph family, and frame delay encoded in a replay seed.
    pub fn from_seed(seed: ChaosSeed) -> Self {
        Self {
            zero_numbers: seed.0 & 1 != 0,
            arabic_rtl: seed.0 & 2 != 0,
            elevated_hdr: seed.0 & 4 != 0,
            reject_writes: seed.0 & 8 != 0,
            glyphs: match (seed.0 >> 4) & 3 {
                1 => Some(ChaosGlyphs::Keyboard),
                2 => Some(ChaosGlyphs::Ps5),
                3 => Some(ChaosGlyphs::Xbox),
                _ => None,
            },
            latency_frames: (seed.0 >> 6) as u32,
        }
    }
}

#[derive(Default)]
pub(super) struct PreviewLocalizer {
    pub(super) arabic: bool,
}

impl Localizer for PreviewLocalizer {
    fn revision(&self) -> u64 {
        0
    }

    fn locale(&self) -> &str {
        if self.arabic { "ar" } else { "en" }
    }

    fn direction(&self) -> Direction {
        if self.arabic {
            Direction::Rtl
        } else {
            Direction::Ltr
        }
    }

    fn format(&self, _: &L10nRequest<'_>, out: &mut String) -> bool {
        if !self.arabic {
            return false;
        }
        out.push_str(ARABIC_OVERFLOW);
        true
    }

    fn input_prompt(&self, _: &str, family: &str, _: bool) -> Option<InputPrompt> {
        Some(InputPrompt {
            width: 16.0,
            height: 16.0,
            alt: family.into(),
        })
    }
}
