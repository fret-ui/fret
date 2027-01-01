//! Caller-timed quick-time inputs and localized dialogue reveal.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use crate::{seconds, unit};

/// A closed interval in seconds from the start of a timing track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimingWindow {
    start: f32,
    end: f32,
}

impl TimingWindow {
    /// Specifies a closed interval in seconds. The track checks both bounds against its duration.
    pub const fn new(start: f32, end: f32) -> Self {
        Self { start, end }
    }

    /// Earliest accepted time in seconds before latency tolerance.
    pub const fn start(&self) -> f32 {
        self.start
    }

    /// Latest accepted time in seconds before latency tolerance.
    pub const fn end(&self) -> f32 {
        self.end
    }

    fn valid(self, duration: f32) -> bool {
        0.0 <= self.start && self.start <= self.end && self.end <= duration
    }

    fn contains(self, elapsed: f64, tolerance: f64) -> bool {
        elapsed >= f64::from(self.start) - tolerance && elapsed <= f64::from(self.end) + tolerance
    }
}

/// Terminal result of one timing attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimingOutcome {
    /// Input landed in the success window outside the sweet spot.
    Hit,
    /// Input landed in the higher-priority sweet window.
    Sweet,
    /// Input occurred outside the tolerated success window.
    Miss,
    /// The deadline passed without an attempt.
    Expired,
}

/// One timing attempt with an optional narrower sweet window for active reloads.
#[derive(Debug)]
pub struct TimingTrack {
    duration: f32,
    success: TimingWindow,
    sweet: Option<TimingWindow>,
    latency_tolerance: f32,
    elapsed: f64,
    outcome: Option<TimingOutcome>,
}

impl TimingTrack {
    /// Latency tolerance extends both ends of each window and gives the track the
    /// same grace period after its nominal duration. The sweet window takes priority.
    pub fn new(
        duration: f32,
        success: TimingWindow,
        sweet: Option<TimingWindow>,
        latency_tolerance: f32,
    ) -> Option<Self> {
        if !duration.is_finite()
            || duration <= 0.0
            || !latency_tolerance.is_finite()
            || latency_tolerance < 0.0
            || !success.valid(duration)
            || sweet.is_some_and(|window| {
                !window.valid(duration) || window.start < success.start || window.end > success.end
            })
        {
            return None;
        }
        Some(Self {
            duration,
            success,
            sweet,
            latency_tolerance,
            elapsed: 0.0,
            outcome: None,
        })
    }

    /// Returns elapsed time as a fraction capped at one during the grace period.
    pub fn progress(&self) -> f32 {
        let duration = f64::from(self.duration);
        unit((self.elapsed.min(duration) / duration) as f32)
    }

    /// Returns the recorded result, or `None` while the attempt is open.
    pub fn outcome(&self) -> Option<TimingOutcome> {
        self.outcome
    }

    /// Advances by host-supplied seconds and returns an expiry only on its transition.
    pub fn tick(&mut self, dt: f32) -> Option<TimingOutcome> {
        if self.outcome.is_some() {
            return None;
        }
        self.elapsed += f64::from(seconds(dt));
        let deadline = f64::from(self.duration) + f64::from(self.latency_tolerance);
        if self.elapsed > deadline {
            self.elapsed = deadline;
            self.outcome = Some(TimingOutcome::Expired);
        }
        self.outcome
    }

    /// Judges one routed press at the current elapsed time. An attempt settles once.
    pub fn press(&mut self) -> Option<TimingOutcome> {
        if self.outcome.is_some() {
            return None;
        }
        let tolerance = f64::from(self.latency_tolerance);
        let outcome = if self
            .sweet
            .is_some_and(|window| window.contains(self.elapsed, tolerance))
        {
            TimingOutcome::Sweet
        } else if self.success.contains(self.elapsed, tolerance) {
            TimingOutcome::Hit
        } else {
            TimingOutcome::Miss
        };
        self.outcome = Some(outcome);
        self.outcome
    }

    /// Restarts the timing attempt with the configured windows.
    pub fn reset(&mut self) {
        self.elapsed = 0.0;
        self.outcome = None;
    }
}

/// Effect of advancing a line during or after text reveal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogAdvance {
    /// Reveal the rest of the current line immediately.
    CompletedLine,
    /// Ask the host to supply the next line.
    AdvanceRequested,
}

/// Reveals a host-localized line on extended Unicode grapheme cluster boundaries without
/// mid-line layout reflow.
///
/// Use [`Self::apply_to_tree`] (or [`Self::full_text`] + [`Self::visible_chars_for_motion`]) so
/// `fret-core` shapes the complete wrapped paragraph once and reveals glyphs post-shaping via
/// `TextStyle::reveal`.
#[derive(Debug)]
pub struct DialogBox {
    line: Arc<str>,
    total_chars: usize,
    visible_chars: usize,
    visible_bytes: usize,
    seconds_per_character: f64,
    until_next_character: f64,
    // Both presentation APIs take &self. Latch a completed reveal for this line
    // without losing Sync. The flag publishes no other state.
    revealed_for_motion: AtomicBool,
    advance_requested: bool,
}

impl DialogBox {
    /// Starts revealing a line at a positive finite rate in graphemes per second.
    pub fn new(line: impl Into<Arc<str>>, characters_per_second: f32) -> Option<Self> {
        if !characters_per_second.is_finite() || characters_per_second <= 0.0 {
            return None;
        }
        let line: Arc<str> = line.into();
        let total_chars = fret_core::text::reveal_grapheme_count(&line);
        let delay = f64::from(characters_per_second).recip();
        Some(Self {
            line,
            total_chars,
            visible_chars: 0,
            visible_bytes: 0,
            seconds_per_character: delay,
            until_next_character: delay,
            revealed_for_motion: AtomicBool::new(false),
            advance_requested: false,
        })
    }

    /// Starts the host's next line, including when consecutive lines share the same text.
    pub fn set_line(&mut self, line: impl Into<Arc<str>>) {
        self.line = line.into();
        self.total_chars = fret_core::text::reveal_grapheme_count(&self.line);
        self.visible_chars = 0;
        self.visible_bytes = 0;
        self.until_next_character = self.seconds_per_character;
        *self.revealed_for_motion.get_mut() = false;
        self.advance_requested = false;
    }

    /// Complete text for one-shot shaping so line breaks remain stable during reveal.
    pub fn full_text(&self) -> &str {
        &self.line
    }

    /// Total extended Unicode grapheme clusters in the active line.
    pub fn total_chars(&self) -> usize {
        self.total_chars
    }

    /// Number of extended Unicode grapheme clusters currently revealed (for `TextStyle::reveal`).
    pub fn visible_chars(&self) -> usize {
        if self.is_complete() {
            self.total_chars
        } else {
            self.visible_chars
        }
    }

    /// Presenting with reduced motion completes this line until [`Self::set_line`],
    /// even if motion is re-enabled before the next press.
    pub fn visible_chars_for_motion(&self, reduced_motion: bool) -> usize {
        if reduced_motion {
            self.revealed_for_motion.store(true, Ordering::Relaxed);
        }
        self.visible_chars()
    }

    /// Borrows the revealed prefix ending at a grapheme boundary.
    pub fn visible_text(&self) -> &str {
        if self.is_complete() {
            &self.line
        } else {
            &self.line[..self.visible_bytes]
        }
    }

    /// Reports whether the whole line is visible, including reduced-motion reveal.
    pub fn is_complete(&self) -> bool {
        self.visible_bytes == self.line.len() || self.revealed_for_motion.load(Ordering::Relaxed)
    }

    /// Synchronizes a `UiTree` text node using post-shaping `visible_chars` reveal.
    ///
    /// Sets the complete line only when the underlying string changes, then updates
    /// `TextStyle::reveal` so wrapped lines never reflow or jump words mid-reveal.
    pub fn apply_to_tree(
        &self,
        tree: &mut fret_core::UiTree,
        text_node: fret_core::NodeId,
        reduced_motion: bool,
    ) -> bool {
        let already_same = matches!(
            tree.text_content(text_node),
            Some(fret_core::text::TextContent::Plain(current)) if current == self.line.as_ref()
        );
        if !already_same
            && tree
                .set_text_authoritative(text_node, self.line.as_ref())
                .is_err()
        {
            return false;
        }
        let visible = self.visible_chars_for_motion(reduced_motion);
        use fret_core::text::RevealLimit;
        let limit = if visible == self.total_chars {
            RevealLimit::All
        } else {
            RevealLimit::Chars(u32::try_from(visible).unwrap_or(u32::MAX))
        };
        tree.set_reveal_limit(text_node, limit).unwrap_or(false) || !already_same
    }

    /// Reveals any extended grapheme clusters due this frame, carrying fractional time between ticks.
    pub fn tick(&mut self, dt: f32) -> bool {
        if self.is_complete() {
            return false;
        }
        let mut remaining = f64::from(seconds(dt));
        let before = self.visible_bytes;
        while let Some(grapheme) =
            fret_core::text::next_reveal_grapheme(&self.line[self.visible_bytes..])
        {
            if remaining < self.until_next_character {
                self.until_next_character -= remaining;
                break;
            }
            remaining -= self.until_next_character;
            self.visible_bytes += grapheme.len();
            self.visible_chars += 1;
            self.until_next_character = self.seconds_per_character * pause_weight(grapheme);
        }
        before != self.visible_bytes
    }

    /// A press first completes a revealing line. A press on a complete line requests
    /// advancement once, until the host supplies the next line.
    pub fn press_advance(&mut self) -> Option<DialogAdvance> {
        if !self.is_complete() {
            self.visible_bytes = self.line.len();
            self.visible_chars = self.total_chars;
            return Some(DialogAdvance::CompletedLine);
        }
        if self.advance_requested {
            return None;
        }
        self.advance_requested = true;
        Some(DialogAdvance::AdvanceRequested)
    }
}

fn pause_weight(grapheme: &str) -> f64 {
    if grapheme == "\r\n" {
        return 3.0;
    }
    match grapheme.chars().next() {
        Some('.' | '!' | '?' | '…' | '。' | '！' | '？' | '؟' | '\n') => 3.0,
        Some(',' | ';' | ':' | '，' | '、' | '；' | '：' | '،' | '؛') => 2.0,
        _ => 1.0,
    }
}
