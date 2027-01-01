//! Pane-bound transport and host-skinned navigation.
use super::{DopesheetSession, Result};
use dopesheet::{
    ClockBinding, EvalInterval, PanePlaybackInterval, PlaybackController, PlaybackIntervals,
    RangeBarConfig, RangeBarGeometry, SeekCause, SessionId, TickReal, TimeBounds, TimeRangeDrag,
    TransportRevisions, ValueRangeDrag, interaction::LoopMode,
};

impl DopesheetSession {
    /// Transport mirrored from the active pane's clock.
    pub fn playback(&self) -> &PlaybackController {
        self.view().playback()
    }

    /// Current clock source of a live pane.
    pub fn clock_binding(&self, pane: SessionId) -> Result<ClockBinding> {
        Ok(self.host.clock_binding(pane)?)
    }

    /// Join a clock group or use shared, independent or externally driven timing.
    pub fn set_clock_binding(&mut self, pane: SessionId, binding: ClockBinding) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_clock_binding(pane, binding)?)
    }

    /// Revision counters for explicit transport commands on the active pane.
    pub fn transport_revisions(&self) -> TransportRevisions {
        self.view().transport_revisions()
    }

    /// Changes on every seek, including repeated seeks to the same tick, never on advancement.
    pub fn playhead_seek_revision(&self) -> u64 {
        self.transport_revisions().seek
    }

    /// Source of the most recent explicit seek.
    pub fn last_seek_cause(&self) -> Option<SeekCause> {
        self.view().last_seek_cause()
    }

    /// Start the bound clock.
    pub fn play(&mut self) {
        self.host.play(self.active).expect("live active pane");
    }

    /// Pause the bound clock.
    pub fn pause(&mut self) {
        self.host.pause(self.active).expect("live active pane");
    }

    /// Toggle the bound clock.
    pub fn toggle_playback(&mut self) {
        self.host
            .toggle_playback(self.active)
            .expect("live active pane");
    }

    /// Whether the active pane is playing.
    pub fn is_playing(&self) -> bool {
        self.playback().is_playing()
    }

    /// Whether any internally stepped pane needs another host frame.
    pub fn needs_tick(&self) -> bool {
        self.host.pane_ids().any(|id| {
            self.host
                .pane(id)
                .is_some_and(|p| p.session().playback().is_playing())
                && !matches!(self.host.clock_binding(id), Ok(ClockBinding::External))
        })
    }

    /// Set the loop window on the bound clock.
    pub fn set_loop_mode(&mut self, mode: LoopMode) {
        self.host
            .set_loop_range(self.active, mode.range())
            .expect("live active pane");
    }

    /// Current sub-tick position.
    pub fn playhead(&self) -> TickReal {
        self.playback().playhead()
    }

    /// Seek to an integral or fractional tick on the bound clock.
    pub fn set_playhead(&mut self, tick: impl Into<TickReal>) -> EvalInterval {
        self.seek_with_cause(tick, SeekCause::Programmatic)
    }

    /// Seek and preserve the host's reason for the discontinuity.
    pub fn seek_with_cause(&mut self, tick: impl Into<TickReal>, cause: SeekCause) -> EvalInterval {
        self.host
            .seek_with_cause(self.active, tick.into(), cause)
            .expect("live active pane")
    }

    /// Step by signed frames at the document's rational frame rate.
    pub fn step_frames(&mut self, delta: i64) -> Result<EvalInterval> {
        Ok(self.host.step_frame(self.active, delta)?)
    }

    /// Advance all clocks once. Return the shared traversal or the first moving pane.
    pub fn advance_playback(&mut self, dt_secs: f64) -> Result<EvalInterval> {
        Ok(self.host.step_playback(dt_secs)?)
    }

    /// Advance once and refill a reusable buffer in pane order, excluding external clocks.
    pub fn step_playback_into(
        &mut self,
        dt_secs: f64,
        out: &mut Vec<PanePlaybackInterval>,
    ) -> Result<EvalInterval> {
        Ok(self.host.step_playback_into(dt_secs, out)?)
    }

    /// Start an ordered shared frame report. Append later seeks with [`PlaybackIntervals::push`].
    pub fn step_playback(&mut self, dt_secs: f64) -> Result<PlaybackIntervals> {
        let mut intervals = PlaybackIntervals::default();
        intervals.push(self.advance_playback(dt_secs)?);
        Ok(intervals)
    }

    /// Project the active time window to a skinless range bar.
    pub fn time_range_bar(
        &self,
        domain: TimeBounds,
        config: RangeBarConfig,
    ) -> Result<RangeBarGeometry> {
        Ok(self.host.time_range_bar(self.active, domain, config)?)
    }

    /// Hit-test the time bar and capture its starting window.
    pub fn begin_time_range_drag(
        &self,
        domain: TimeBounds,
        config: RangeBarConfig,
        x_px: f32,
    ) -> Result<Option<TimeRangeDrag>> {
        Ok(self
            .host
            .begin_time_range_drag(self.active, domain, config, x_px)?)
    }

    /// Pan or resize the active time window from its drag origin.
    pub fn apply_time_range_drag(
        &mut self,
        drag: &TimeRangeDrag,
        x_px: f32,
        min_span: TickReal,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .apply_time_range_drag(self.active, drag, x_px, min_span)?)
    }

    /// Recenter the active time window at a bar coordinate.
    pub fn jump_time_range_bar(
        &mut self,
        domain: TimeBounds,
        config: RangeBarConfig,
        x_px: f32,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .jump_time_range_bar(self.active, domain, config, x_px)?)
    }

    /// Project the active value window to a skinless range bar.
    pub fn value_range_bar(
        &self,
        domain: [f64; 2],
        config: RangeBarConfig,
    ) -> Result<RangeBarGeometry> {
        Ok(self.host.value_range_bar(self.active, domain, config)?)
    }

    /// Hit-test the value bar and capture its starting window.
    pub fn begin_value_range_drag(
        &self,
        domain: [f64; 2],
        config: RangeBarConfig,
        y_px: f32,
    ) -> Result<Option<ValueRangeDrag>> {
        Ok(self
            .host
            .begin_value_range_drag(self.active, domain, config, y_px)?)
    }

    /// Pan or resize the active value window from its drag origin.
    pub fn apply_value_range_drag(
        &mut self,
        drag: &ValueRangeDrag,
        y_px: f32,
        min_span: f64,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .apply_value_range_drag(self.active, drag, y_px, min_span)?)
    }

    /// Recenter the active value window at a bar coordinate.
    pub fn jump_value_range_bar(
        &mut self,
        domain: [f64; 2],
        config: RangeBarConfig,
        y_px: f32,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .jump_value_range_bar(self.active, domain, config, y_px)?)
    }
}
