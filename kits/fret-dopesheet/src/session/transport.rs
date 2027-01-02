//! Pane-bound transport, tool & range controls, pane linking, and host-skinned navigation.
use super::{DopesheetSession, Result};
use dopesheet::{
    BoundsScope, ClockBinding, EditToolMode, EvalInterval, FrameOutcome, InputOutcome, LinkGroupId,
    PaneLinkPolicy, PanePlaybackInterval, PlaybackController, PlaybackIntervals, RangeBarConfig,
    RangeBarGeometry, RepaintHint, SeekCause, SessionId, TickRange, TickReal, TimeBounds,
    TimeRangeDrag, TransportRevisions, ValueRangeDrag, interaction::LoopMode,
    time::ruler::RulerMode,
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

    /// Single scheduling hint aggregated across all panes (playback clocks, viewport
    /// animators, and drag edge auto-panning).
    pub fn repaint_hint(&self) -> RepaintHint {
        let mut hint = RepaintHint::Idle;
        for id in self.host.pane_ids() {
            let Some(pane) = self.host.pane(id) else {
                continue;
            };
            hint = hint.merge(pane.session().view_repaint_hint());
            if !matches!(self.host.clock_binding(id), Ok(ClockBinding::External))
                && pane.session().playback().is_playing()
                && pane.session().playback().speed() != 0.0
            {
                hint = hint.merge(RepaintHint::Continuous);
            }
        }
        hint
    }

    /// Whether any internally stepped pane or active viewport motion needs another host frame.
    pub fn needs_tick(&self) -> bool {
        self.repaint_hint().needs_tick()
    }

    /// Set the loop window on the bound clock.
    pub fn set_loop_mode(&mut self, mode: LoopMode) {
        self.host
            .set_loop_range(self.active, mode.range())
            .expect("live active pane");
    }

    /// Enable or disable looping on the active pane's clock while remembering the last range.
    pub fn set_loop_enabled(&mut self, enabled: bool) -> Result<()> {
        Ok(self.host.set_loop_enabled(self.active, enabled)?)
    }

    /// Set the playback speed multiplier on the active pane's clock.
    pub fn set_speed(&mut self, speed: f64) -> Result<()> {
        Ok(self.host.set_speed(self.active, speed)?)
    }

    /// Active direct-manipulation tool mode for the active pane.
    pub fn tool_mode(&self) -> EditToolMode {
        self.view().tool_mode
    }

    /// Switch direct-manipulation tool mode (`Select`, `Trim`, `Roll`, `Ripple`, `Razor`, `Slip`, `Slide`).
    pub fn set_tool_mode(&mut self, mode: EditToolMode) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_tool_mode(self.active, mode)?)
    }

    /// Work range configured on the active pane, independent of transport looping.
    pub fn work_range(&self) -> Option<TickRange> {
        self.view().work_range()
    }

    /// Set or clear the work range projected into the active pane's overlay layer.
    pub fn set_work_range(&mut self, range: Option<TickRange>) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_work_range(self.active, range)?)
    }

    /// Parent sub-sequence context window on the active pane, if any.
    pub fn context_range(&self) -> Option<TickRange> {
        self.view().context_range()
    }

    /// Set or clear the parent sub-sequence context window dimmed outside its range.
    pub fn set_context_range(&mut self, range: Option<TickRange>) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_context_range(self.active, range)?)
    }

    /// Switch ruler time units, resolving unsupported drop-frame modes for the document timebase.
    pub fn set_ruler_mode(&mut self, mode: RulerMode) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.set_ruler_mode(self.active, mode)?)
    }

    /// Optional secondary ruler time unit band on the active pane.
    pub fn secondary_ruler_mode(&self) -> Option<RulerMode> {
        self.viewport().secondary_ruler_mode
    }

    /// Set or clear the optional secondary ruler band on the active pane, resolving unsupported
    /// drop-frame requests against the document timebase.
    pub fn set_secondary_ruler_mode(&mut self, mode: Option<RulerMode>) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.set_secondary_ruler_mode(self.active, mode)?)
    }

    /// Compute the document or filtered/selected time extent for framing or range bars.
    pub fn time_bounds(&self, scope: BoundsScope) -> Result<Option<TimeBounds>> {
        Ok(self.host.time_bounds(self.active, scope)?)
    }

    /// Current horizontal time window of the active pane.
    pub fn time_window(&self) -> Result<TimeBounds> {
        Ok(self.host.time_window(self.active)?)
    }

    /// Current vertical value window of the active pane.
    pub fn value_window(&self) -> Result<[f64; 2]> {
        Ok(self.host.value_window(self.active)?)
    }

    /// Set the horizontal time window of the active pane and propagate to linked peers.
    pub fn set_time_window(&mut self, bounds: TimeBounds) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.set_time_window(self.active, bounds)?)
    }

    /// Link or unlink a pane to a shared synchronization group with the given policy mask.
    pub fn set_pane_link(
        &mut self,
        pane: SessionId,
        group: Option<LinkGroupId>,
        policy: PaneLinkPolicy,
    ) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_pane_link(pane, group, policy)?)
    }

    /// Propagate changes from a pane to all matching peers in its link group.
    pub fn sync_links(&mut self, origin: SessionId) -> Result<()> {
        Ok(self.host.sync_links(origin)?)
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

    /// Advance playback clocks, drag edge auto-pan, viewport animations, and playhead follow
    /// across all panes by one frame (`dt_secs`).
    pub fn advance_frame(&mut self, dt_secs: f64) -> Result<FrameOutcome> {
        Ok(self.host.advance_frame(dt_secs)?)
    }

    /// Advance only clockless wall-clock UI view motion (`EdgeAutoPan`, `ViewportAnimator`,
    /// `PlayheadFollowMode`) on the active pane without stepping playback clocks.
    pub fn advance_view(&mut self, dt_secs: f64) -> Result<InputOutcome> {
        Ok(self.host.advance_view(self.active, dt_secs)?)
    }

    /// Advance one frame and append active-pane playback intervals (including synthetic
    /// edge-auto-pan scrub seeks) to `out`.
    pub fn advance_frame_into(
        &mut self,
        dt_secs: f64,
        out: &mut PlaybackIntervals,
    ) -> Result<FrameOutcome> {
        let outcome = self
            .host
            .advance_frame_into(dt_secs, &mut self.pane_intervals)?;
        let mut pushed = false;
        for entry in &self.pane_intervals {
            if entry.session_id == self.active {
                out.push(entry.interval);
                pushed = true;
            }
        }
        if !pushed
            && (outcome.playback_interval.delta != TickReal::ZERO
                || outcome.playback_interval.is_seek())
        {
            out.push(outcome.playback_interval);
        }
        Ok(outcome)
    }

    /// Advance one frame and refill `out` with per-pane playback intervals in session order.
    pub fn advance_frame_panes_into(
        &mut self,
        dt_secs: f64,
        out: &mut Vec<PanePlaybackInterval>,
    ) -> Result<FrameOutcome> {
        Ok(self.host.advance_frame_into(dt_secs, out)?)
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
