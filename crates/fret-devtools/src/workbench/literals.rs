//! Live preview of a source literal during an edit lease.

use fret_core::{EditPhase, KeyCode, KeyStroke, TransactionId, input::ShortcutPlatform};

/// Half-open byte interval in a source revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ByteRange {
    /// Inclusive UTF-8 byte offset of the first character.
    pub start: usize,
    /// Exclusive byte offset immediately after the selected text.
    pub end: usize,
}

/// Single source replacement produced when a literal scrub commits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub(crate) range: ByteRange,
    pub(crate) replacement: String,
}

impl TextEdit {
    /// Transfers the replacement text to an editor without copying it.
    pub fn into_replacement(self) -> String {
        self.replacement
    }

    /// Describes a replacement in the original source.
    pub const fn new(range: ByteRange, replacement: String) -> Self {
        Self { range, replacement }
    }

    /// Interval in the checked source revision to replace.
    pub const fn range(&self) -> ByteRange {
        self.range
    }

    /// Complete spelling of the edited expression.
    pub fn replacement(&self) -> &str {
        &self.replacement
    }
}

/// Time suffix used when writing a duration literal back to source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DurationUnit {
    /// Express the amount in thousandths of a second using `ms`.
    Milliseconds,
    /// Express the amount in seconds using `s`.
    Seconds,
}

/// Typed preview value that can be written back as one source expression.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum LiteralValue {
    /// Finite unitless numeric literal.
    Scalar(f64),
    /// Nonnegative time quantity with an explicit suffix.
    Duration {
        /// Finite magnitude in the associated time unit.
        amount: f64,
        /// Unit used to interpret and format the magnitude.
        unit: DurationUnit,
    },
    /// Perceptual color literal with optional explicit opacity.
    Oklch {
        /// Finite OKLCH lightness component.
        lightness: f64,
        /// Finite nonnegative distance from the neutral axis.
        chroma: f64,
        /// Hue angle in degrees.
        hue_degrees: f64,
        /// Explicit opacity in `0..=1`, or `None` to omit the alpha argument.
        alpha: Option<f64>,
    },
}

impl LiteralValue {
    fn valid(self) -> bool {
        match self {
            Self::Scalar(value) => value.is_finite(),
            Self::Duration { amount, .. } => amount.is_finite() && amount >= 0.0,
            Self::Oklch {
                lightness,
                chroma,
                hue_degrees,
                alpha,
            } => {
                lightness.is_finite()
                    && chroma.is_finite()
                    && chroma >= 0.0
                    && hue_degrees.is_finite()
                    && alpha.is_none_or(|a| (0.0..=1.0).contains(&a))
            }
        }
    }

    fn source(self) -> String {
        match self {
            Self::Scalar(value) => value.to_string(),
            Self::Duration {
                amount,
                unit: DurationUnit::Milliseconds,
            } => format!("{amount}ms"),
            Self::Duration {
                amount,
                unit: DurationUnit::Seconds,
            } => format!("{amount}s"),
            Self::Oklch {
                lightness,
                chroma,
                hue_degrees,
                alpha: None,
            } => {
                format!("oklch({lightness}, {chroma}, {hue_degrees}deg)")
            }
            Self::Oklch {
                lightness,
                chroma,
                hue_degrees,
                alpha: Some(alpha),
            } => {
                format!("oklch({lightness}, {chroma}, {hue_degrees}deg, {alpha})")
            }
        }
    }
}

/// A complete, independently editable CST expression in a pinned source revision.
#[derive(Debug, Clone, Copy)]
pub struct LiteralSite<'a> {
    source: &'a str,
    range: ByteRange,
    value: LiteralValue,
}

impl<'a> LiteralSite<'a> {
    /// The source adapter supplies a CST-verified literal range and its typed value.
    pub fn from_cst(source: &'a str, range: ByteRange, value: LiteralValue) -> Option<Self> {
        let text = source.get(range.start..range.end)?;
        (!text.is_empty() && value.valid()).then_some(Self {
            source,
            range,
            value,
        })
    }

    /// Returns the byte interval verified by the source adapter.
    pub fn range(self) -> ByteRange {
        self.range
    }
    /// Returns the original typed value before preview overrides.
    pub fn value(self) -> LiteralValue {
        self.value
    }
}

/// Ordered host operation emitted during a literal drag.
#[derive(Debug, Clone, Copy, PartialEq)]
#[non_exhaustive]
pub enum ScrubEffect {
    /// Publish a phase of the active preview transaction.
    Lease {
        /// Identifier shared by all phases of this drag.
        tx: TransactionId,
        /// Literal location in the pinned document revision.
        range: ByteRange,
        /// Lifecycle stage of the preview edit.
        phase: EditPhase,
        /// Typed literal carried by this phase.
        value: LiteralValue,
    },
    /// Map to the host's continuous pointer grab and feed relative motion as live values.
    LockCursor,
    /// Release the grab and restore the surface-local start point.
    RestoreCursor([f32; 2]),
    /// Invoke document undo after canceling the drag and releasing the pointer.
    Undo,
}

/// Failure to begin, update, or commit a literal scrub lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ScrubError {
    /// A second scrub was requested while another drag owns the document.
    #[error("a literal drag is already active")]
    Busy,
    /// The transaction does not own an active drag.
    #[error("the literal drag lease is inactive or belongs to another transaction")]
    LeaseMismatch,
    /// The supplied source no longer matches the pinned revision.
    #[error("the source revision changed")]
    Stale,
    /// The cursor or literal is invalid, or the preview changed literal kind.
    #[error("the preview value must be finite and match the literal's type")]
    InvalidValue,
}

#[derive(Debug)]
struct Lease<'a> {
    tx: TransactionId,
    site: LiteralSite<'a>,
    value: LiteralValue,
    cursor: [f32; 2],
}

impl Lease<'_> {
    fn effect(&self, phase: EditPhase, value: LiteralValue) -> ScrubEffect {
        ScrubEffect::Lease {
            tx: self.tx,
            range: self.site.range,
            phase,
            value,
        }
    }

    fn finish(self, phase: EditPhase, emit: &mut impl FnMut(ScrubEffect)) {
        let value = if phase == EditPhase::Cancel {
            self.site.value
        } else {
            self.value
        };
        emit(self.effect(phase, value));
        emit(ScrubEffect::RestoreCursor(self.cursor));
    }
}

/// Owns the active drag until it either settles or sends a cancellation.
#[derive(Debug, Default)]
struct LeasePreemptionGuard<'a> {
    active: Option<Lease<'a>>,
}

impl<'a> LeasePreemptionGuard<'a> {
    fn take(&mut self, tx: TransactionId) -> Result<Lease<'a>, ScrubError> {
        if self.active.as_ref().is_none_or(|lease| lease.tx != tx) {
            return Err(ScrubError::LeaseMismatch);
        }
        self.active.take().ok_or(ScrubError::LeaseMismatch)
    }

    /// Consumes Escape, Ctrl+Z or primary-modifier Z during a drag. Deliver the effects in order
    /// before forwarding any remaining input. Shift-Z stays available for the host's redo.
    fn preempt_shortcut(
        &mut self,
        stroke: &KeyStroke,
        platform: ShortcutPlatform,
        mut emit: impl FnMut(ScrubEffect),
    ) -> bool {
        let undo = !stroke.modifiers.shift
            && (platform.is_primary(stroke.modifiers)
                || ShortcutPlatform::Control.is_primary(stroke.modifiers))
            && matches!(&stroke.key, KeyCode::Character(key) if key.eq_ignore_ascii_case("z"));
        let escape = stroke.key == KeyCode::Escape && !stroke.modifiers.shortcut();
        if (escape || undo)
            && let Some(lease) = self.active.take()
        {
            lease.finish(EditPhase::Cancel, &mut emit);
            if undo {
                emit(ScrubEffect::Undo);
            }
            return true;
        }
        false
    }
}

/// The per-document table stores the single active pointer scrub inline. Live samples
/// update it by value and can be read by the preview without reparsing or allocating.
#[derive(Debug)]
pub struct LiteralOverrideTable<'a> {
    source: &'a str,
    guard: LeasePreemptionGuard<'a>,
}

impl<'a> LiteralOverrideTable<'a> {
    /// Pins the document text and starts without an active preview.
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            guard: LeasePreemptionGuard::default(),
        }
    }

    /// Returns the live override only for the exact range being scrubbed.
    pub fn get(&self, range: ByteRange) -> Option<LiteralValue> {
        let lease = self.guard.active.as_ref()?;
        (lease.site.range == range).then_some(lease.value)
    }

    /// Acquires the sole scrub lease and requests pointer lock at the supplied start position.
    pub fn begin(
        &mut self,
        tx: TransactionId,
        site: LiteralSite<'a>,
        cursor: [f32; 2],
        mut emit: impl FnMut(ScrubEffect),
    ) -> Result<(), ScrubError> {
        if self.guard.active.is_some() {
            return Err(ScrubError::Busy);
        }
        if !same_source(self.source, site.source) {
            return Err(ScrubError::Stale);
        }
        if !cursor.into_iter().all(f32::is_finite) {
            return Err(ScrubError::InvalidValue);
        }
        let lease = Lease {
            tx,
            site,
            value: site.value,
            cursor,
        };
        let begin = lease.effect(EditPhase::Begin, lease.value);
        self.guard.active = Some(lease);
        emit(begin);
        emit(ScrubEffect::LockCursor);
        Ok(())
    }

    /// Updates the matching preview with a validated value of the original literal kind.
    pub fn live(
        &mut self,
        tx: TransactionId,
        value: LiteralValue,
        emit: impl FnOnce(ScrubEffect),
    ) -> Result<(), ScrubError> {
        let lease = self
            .guard
            .active
            .as_mut()
            .filter(|lease| lease.tx == tx)
            .ok_or(ScrubError::LeaseMismatch)?;
        if !value.valid()
            || std::mem::discriminant(&lease.site.value) != std::mem::discriminant(&value)
        {
            return Err(ScrubError::InvalidValue);
        }
        lease.value = value;
        emit(lease.effect(EditPhase::Live, value));
        Ok(())
    }

    /// Emits at most one surgical byte edit. The host applies it to the checked source
    /// revision in one editor transaction or via its atomic source writer.
    pub fn commit(
        &mut self,
        tx: TransactionId,
        current: &str,
        mut emit: impl FnMut(ScrubEffect),
    ) -> Result<Option<TextEdit>, ScrubError> {
        let lease = self.guard.take(tx)?;
        if !same_source(self.source, current) {
            lease.finish(EditPhase::Cancel, &mut emit);
            return Err(ScrubError::Stale);
        }
        let edit = (lease.value != lease.site.value).then(|| TextEdit {
            range: lease.site.range,
            replacement: lease.value.source(),
        });
        lease.finish(EditPhase::Commit, &mut emit);
        Ok(edit)
    }

    /// Ends the matching drag without a source edit and requests cursor restoration.
    pub fn cancel(
        &mut self,
        tx: TransactionId,
        mut emit: impl FnMut(ScrubEffect),
    ) -> Result<(), ScrubError> {
        self.guard.take(tx)?.finish(EditPhase::Cancel, &mut emit);
        Ok(())
    }

    /// Consumes Escape or undo during a drag, emitting cancellation before any undo request.
    pub fn preempt_shortcut(
        &mut self,
        stroke: &KeyStroke,
        platform: ShortcutPlatform,
        emit: impl FnMut(ScrubEffect),
    ) -> bool {
        self.guard.preempt_shortcut(stroke, platform, emit)
    }
}

fn same_source(first: &str, second: &str) -> bool {
    std::ptr::eq(first, second) || first == second
}

/// Reflection bridges can skip collapsed sections and refresh from the latest revision on reopen.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SectionSync {
    expanded: bool,
    synced_revision: Option<u64>,
}

impl SectionSync {
    /// Sets section visibility and invalidates the saved revision when collapsing.
    pub fn set_expanded(&mut self, expanded: bool) {
        self.expanded = expanded;
        if !expanded {
            self.synced_revision = None;
        }
    }

    /// Reports whether the expanded section has yet to reflect this revision.
    pub fn needs_sync(self, revision: u64) -> bool {
        self.expanded && self.synced_revision != Some(revision)
    }

    /// Records the applied revision only while the section is expanded.
    pub fn mark_synced(&mut self, revision: u64) {
        if self.expanded {
            self.synced_revision = Some(revision);
        }
    }
}
