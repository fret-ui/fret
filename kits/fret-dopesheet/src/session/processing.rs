//! Curve authoring tools, ghost references, sculpting, compound edits, offline processing,
//! clipboard, and `dopesheet::studio` SSOT queries.

use super::{DopesheetSession, Result};
use dopesheet::{
    ActiveDragFeedback, AutoKeyChange, AutoKeyMode, ChannelGroupId, CoreError, CurveIsolationMode,
    CurveProcessingWorkspace, CurveSculptMode, EditCapabilities, GestureCancellation,
    HistoryJumpStamp, InteractionProfile, KeyId, LeaseId, RetimePivotMode, SessionId, Tick,
    TimeExtend, TimeExtendSide, TrackId,
    curve::{
        BakeOptions, SimplifyOptions, SmoothOptions, TangentMode, bake_curve_into, plan_bake_curve,
        plan_clean_redundant_keys, plan_resample_curve, plan_simplify_curve, plan_smooth_curve,
    },
    interaction::{
        EulerFilterOptions, KeyClipboard, MirrorAxis, PasteOptions, QuantizeGrid,
        SoftSelectionConfig, plan_euler_filter, plan_insert_keys_at_tick, plan_mirror_keys,
        plan_quantize_keys, plan_set_compound_values_masked, plan_time_extend,
    },
    model::{
        CurveKey,
        preview::{KeyCollisionPolicy, ReadView},
    },
    studio::{
        self, CompoundEditSession, CompoundInspectorSnapshot, ContextMenuModel,
        DragFeedbackCapsule, HistoryPanelModel, InspectorModel, SelectionInspection, ToolbarAction,
        ToolbarState, format_drag_feedback,
    },
};

impl DopesheetSession {
    // --- Ghost reference curves & curve pinning / isolation ---

    /// Capture ephemeral ghost reference copies of `tracks` in the active pane.
    pub fn capture_ghost_curves(&mut self, tracks: &[TrackId]) -> Result<usize> {
        self.require_idle()?;
        Ok(self.host.capture_ghost_curves(self.active, tracks)?)
    }

    /// Toggle visibility of captured ghost reference curves in the active pane.
    pub fn toggle_ghost_curves(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.toggle_ghost_curves(self.active)?)
    }

    /// Discard all captured ghost reference curves in the active pane.
    pub fn clear_ghost_curves(&mut self) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.clear_ghost_curves(self.active)?)
    }

    /// Restore a curve track from its captured ghost reference through shared history.
    pub fn restore_ghost_curve(&mut self, track: TrackId) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.restore_ghost_curve(self.active, track)?.is_some())
    }

    /// Pin or unpin `track` in the active pane's Graph Editor curve pin list.
    pub fn toggle_pin_curve(&mut self, track: TrackId) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.toggle_pin_curve(self.active, track)?)
    }

    /// Unpin all curves in the active pane's Graph Editor.
    pub fn clear_pinned_curves(&mut self) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.clear_pinned_curves(self.active)?)
    }

    /// Set Graph Editor curve isolation mode (`Off`, `SoloPinned`, `DimUnpinned`).
    pub fn set_curve_isolation(&mut self, mode: CurveIsolationMode) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_curve_isolation(self.active, mode)?)
    }

    // --- Interactive curve sculpting & breakdown scrubbing ---

    /// Start an interactive multi-key curve sculpting preview on `keys`.
    pub fn begin_curve_sculpt(
        &mut self,
        keys: &[(TrackId, KeyId)],
        mode: CurveSculptMode,
    ) -> Result<LeaseId> {
        self.require_idle()?;
        Ok(self.host.begin_curve_sculpt(self.active, keys, mode)?)
    }

    /// Update the live curve sculpting preview factor.
    pub fn update_curve_sculpt(&mut self, factor: f64) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.update_curve_sculpt(self.active, factor)?)
    }

    /// Commit the active curve sculpt through the host's approval and history policies.
    pub fn commit_curve_sculpt(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.commit_curve_sculpt(self.active)?.is_some())
    }

    /// Cancel the active curve sculpt and restore the pre-sculpt state.
    pub fn cancel_curve_sculpt(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.cancel_curve_sculpt(self.active)?)
    }

    /// Start an interactive breakdown tween preview across `tracks` at `at_tick`.
    pub fn begin_breakdown_scrub(
        &mut self,
        tracks: &[TrackId],
        at_tick: Tick,
        tangent_mode: Option<TangentMode>,
    ) -> Result<LeaseId> {
        self.require_idle()?;
        Ok(self
            .host
            .begin_breakdown_scrub(self.active, tracks, at_tick, tangent_mode)?)
    }

    /// Update the active breakdown scrub preview factor in `[0.0, 1.0]` (or overshoot).
    pub fn update_breakdown_scrub(&mut self, factor: f64) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.update_breakdown_scrub(self.active, factor)?)
    }

    // --- Key insertion, Auto-Key, TimeExtend, Retime pivot & masked compound edits ---

    /// Insert or update keys across `tracks` (`Curve`, `Quat`, `Discrete`) at `tick` by
    /// sampling each track's current authored/evaluated value.
    pub fn insert_keys_at_tick(&mut self, tracks: &[TrackId], tick: Tick) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let delta = plan_insert_keys_at_tick(self.doc(), tracks, tick)?;
        if delta.forward_ops.is_empty() {
            return Ok(false);
        }
        Ok(self
            .host
            .apply_edit_from(Some(self.active), &delta, "Insert keys")?
            .is_some())
    }

    /// Insert or update keys across `tracks` at the active pane's current playhead tick.
    pub fn insert_keys_at_playhead(&mut self, tracks: &[TrackId]) -> Result<bool> {
        let tick = self.playhead().floor_tick();
        self.insert_keys_at_tick(tracks, tick)
    }

    /// Current Auto-Key recording mode on the active pane.
    pub fn auto_key_mode(&self) -> AutoKeyMode {
        self.view().auto_key_mode
    }

    /// Set the Auto-Key recording mode (`Off`, `ReplaceOnly`, `InsertOrReplace`) on the active pane.
    pub fn set_auto_key_mode(&mut self, mode: AutoKeyMode) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_auto_key_mode(self.active, mode)?)
    }

    /// Apply Auto-Key changes at the active pane's current playhead according to its [`AutoKeyMode`].
    pub fn apply_auto_key(&mut self, changes: &[AutoKeyChange]) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.apply_auto_key(self.active, changes)?.is_some())
    }

    /// Begin a live keyframe `TimeExtend` gesture on the active pane across visible editable tracks.
    pub fn begin_time_extend(&mut self, side: TimeExtendSide, pivot: Tick) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.begin_time_extend(self.active, side, pivot)?)
    }

    /// Update an active `TimeExtend` gesture live at `0 B` heap allocation.
    pub fn update_time_extend(&mut self, delta_ticks: i64) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.update_time_extend(self.active, delta_ticks)?)
    }

    /// Commit (or freeze under external approval) an active `TimeExtend` gesture.
    pub fn commit_time_extend(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.commit_time_extend(self.active)?.is_some())
    }

    /// Cancel an active or frozen `TimeExtend` gesture and release its preview lease.
    pub fn cancel_time_extend(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.cancel_time_extend(self.active)?)
    }

    /// Translate keys strictly on `spec.side` of `spec.pivot` across `tracks` in one atomic step.
    pub fn time_extend(&mut self, spec: TimeExtend, tracks: &[TrackId]) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let delta = plan_time_extend(self.doc(), spec, tracks)?;
        if delta.forward_ops.is_empty() {
            return Ok(false);
        }
        Ok(self
            .host
            .apply_edit_from(Some(self.active), &delta, "Time extend")?
            .is_some())
    }

    /// Current Retime Cage pivot mode on the active pane.
    pub fn retime_pivot_mode(&self) -> RetimePivotMode {
        self.view().retime_pivot_mode
    }

    /// Set the Retime Cage pivot mode on the active pane.
    pub fn set_retime_pivot_mode(&mut self, mode: RetimePivotMode) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.set_retime_pivot_mode(self.active, mode)?)
    }

    /// Atomically update or insert keys at `tick` only on member tracks of `group_id` whose bit
    /// `(1 << i)` is set in `dirty_mask`.
    pub fn set_compound_values_masked(
        &mut self,
        group_id: ChannelGroupId,
        tick: Tick,
        values: &[f64],
        dirty_mask: u8,
    ) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let delta =
            plan_set_compound_values_masked(self.doc(), group_id, tick, values, dirty_mask)?;
        if delta.forward_ops.is_empty() {
            return Ok(false);
        }
        Ok(self
            .host
            .apply_edit_from(Some(self.active), &delta, "Set compound values")?
            .is_some())
    }

    /// Apply a declarative [`ToolbarAction`] to the active pane through host invariants.
    pub fn apply_toolbar_action(&mut self, action: ToolbarAction) -> Result<bool> {
        self.require_idle()?;
        Ok(ToolbarState::apply(&mut self.host, self.active, action)?)
    }

    // --- Compound inspector live-edit sessions ---

    /// Inspect the currently active host-managed compound edit session, if any.
    pub fn active_compound_edit(&self) -> Option<(SessionId, &CompoundEditSession)> {
        self.host.active_compound_edit()
    }

    /// Begin a live-preview compound inspector edit (e.g., Vec3 / ColorRgba / Euler)
    /// owned by the active pane.
    pub fn begin_compound_edit(&mut self, snapshot: &CompoundInspectorSnapshot) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.begin_compound_edit(self.active, snapshot)?)
    }

    /// Push live preview values to the active compound edit session.
    pub fn update_compound_edit(&mut self, values: &[f64], dirty_mask: u8) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .update_compound_edit(self.active, values, dirty_mask)?)
    }

    /// Commit the active compound edit session as a single atomic Undo step.
    pub fn commit_compound_edit(&mut self, label: &str) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .commit_compound_edit(self.active, label)?
            .is_some())
    }

    /// Cancel the active compound edit session and discard its live preview.
    pub fn cancel_compound_edit(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.cancel_compound_edit()?)
    }

    // --- History jump, soft selection, profile, capabilities & clipboard ---

    /// Jump directly to a stamped history position across the shared Undo/Redo stack.
    pub fn jump_history_stamped(
        &mut self,
        stamp: HistoryJumpStamp,
        position: usize,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .jump_history_stamped_from(self.active, stamp, position)?
            .is_some())
    }

    /// Configure soft selection falloff in the active pane.
    pub fn set_soft_selection(&mut self, config: SoftSelectionConfig) -> Result<()> {
        self.require_idle()?;
        self.view_mut().soft_selection = config;
        Ok(())
    }

    /// Replace the active pane's interaction profile (drag threshold, playhead hit mode,
    /// shift axis-lock, edge auto-pan, reduced motion, etc.).
    pub fn set_interaction_profile(&mut self, profile: InteractionProfile) -> Result<()> {
        self.require_idle()?;
        self.view_mut().set_interaction_profile(profile);
        Ok(())
    }

    /// Restrict or grant edit capabilities on the active pane, cancelling incompatible gestures.
    pub fn set_edit_capabilities(
        &mut self,
        capabilities: EditCapabilities,
    ) -> Result<GestureCancellation> {
        self.require_idle()?;
        Ok(self.host.set_edit_capabilities(self.active, capabilities)?)
    }

    /// Shared key clipboard stored on the multi-view host.
    pub fn clipboard(&self) -> Option<&KeyClipboard> {
        self.host.clipboard()
    }

    /// Replace or clear the host's shared key clipboard.
    pub fn set_clipboard(&mut self, clipboard: Option<KeyClipboard>) {
        self.host.set_clipboard(clipboard);
    }

    /// Copy the active pane's selected keys into a [`KeyClipboard`] and store it on the host.
    pub fn copy_selection(&mut self) -> Result<KeyClipboard> {
        self.require_idle()?;
        let copied = self.host.copy_selection_from(self.active)?;
        if !copied.tracks.is_empty() {
            self.host.set_clipboard(Some(copied.clone()));
        }
        Ok(copied)
    }

    /// Paste keys from `clipboard` (or the host clipboard when `None`) through shared history.
    pub fn paste_keys(
        &mut self,
        clipboard: Option<&KeyClipboard>,
        options: PasteOptions<'_>,
    ) -> Result<bool> {
        self.require_idle()?;
        let receipt = match clipboard {
            Some(source) => self.host.paste_keys_from(self.active, source, options)?,
            None => {
                let Some(owned) = self.host.clipboard().cloned() else {
                    return Ok(false);
                };
                self.host.paste_keys_from(self.active, &owned, options)?
            }
        };
        Ok(receipt.is_some())
    }

    // --- Offline curve processing (reusing session-owned CurveProcessingWorkspace) ---

    /// Borrow the session-owned reusable [`CurveProcessingWorkspace`] for scratch-reused
    /// offline curve sampling and analysis.
    pub fn processing_workspace_mut(&mut self) -> &mut CurveProcessingWorkspace {
        &mut self.processing_workspace
    }

    /// Sample `track` into the session-owned [`CurveProcessingWorkspace`] without allocating
    /// once warmed.
    pub fn sample_baked_curve(
        &mut self,
        track: TrackId,
        options: BakeOptions,
    ) -> Result<&[CurveKey]> {
        let doc = self.host.doc();
        Ok(bake_curve_into(
            doc,
            track,
            ReadView::Committed,
            options,
            &mut self.processing_workspace,
        )?)
    }

    fn require_key_edit(&self) -> Result<()> {
        if !self
            .view()
            .edit_capabilities()
            .contains(EditCapabilities::KEY_EDIT)
        {
            return Err(CoreError::EditRejected("missing KEY_EDIT capability").into());
        }
        Ok(())
    }

    /// Bake a curve track (including modifiers) onto `options.step` and publish through history.
    pub fn bake_curve(&mut self, track: TrackId, options: BakeOptions) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_bake_curve(self.doc(), track, ReadView::Committed, options)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Bake curve")?
            .is_some())
    }

    /// Resample a curve track onto a new sampling grid and publish through history.
    pub fn resample_curve(&mut self, track: TrackId, options: BakeOptions) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_resample_curve(self.doc(), track, ReadView::Committed, options)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Resample curve")?
            .is_some())
    }

    /// Simplify keys on `track` within optional `bounds`, keeping `pinned` keys intact.
    pub fn simplify_curve(
        &mut self,
        track: TrackId,
        bounds: Option<(Tick, Tick)>,
        pinned: &[KeyId],
        options: SimplifyOptions,
    ) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_simplify_curve(self.doc(), track, bounds, pinned, options)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Simplify curve")?
            .is_some())
    }

    /// Smooth keys on `track` within optional `bounds` and publish through history.
    pub fn smooth_curve(
        &mut self,
        track: TrackId,
        bounds: Option<(Tick, Tick)>,
        options: SmoothOptions,
    ) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_smooth_curve(self.doc(), track, bounds, options)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Smooth curve")?
            .is_some())
    }

    /// Remove redundant collinear/flat keys on `track` within tolerance `epsilon`.
    pub fn clean_redundant_keys(
        &mut self,
        track: TrackId,
        bounds: Option<(Tick, Tick)>,
        epsilon: f64,
    ) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_clean_redundant_keys(self.doc(), track, bounds, epsilon)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Clean redundant keys")?
            .is_some())
    }

    /// Mirror the active pane's selected keys across `axis` and publish through history.
    pub fn mirror_keys(&mut self, axis: MirrorAxis) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_mirror_keys(self.doc(), self.selection(), axis)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Mirror keys")?
            .is_some())
    }

    /// Quantize the active pane's selected keys onto `grid` with `collision_policy`.
    pub fn quantize_keys(
        &mut self,
        grid: QuantizeGrid,
        collision_policy: KeyCollisionPolicy,
    ) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let outcome = plan_quantize_keys(self.doc(), self.selection(), grid, collision_policy)?;
        Ok(self
            .host
            .apply_outcome_from(Some(self.active), outcome, "Quantize keys")?
            .is_some())
    }

    /// Apply Euler discontinuity unwrapping across an XYZ curve triple through history.
    pub fn euler_filter(
        &mut self,
        tracks: [TrackId; 3],
        options: EulerFilterOptions,
    ) -> Result<bool> {
        self.require_idle()?;
        self.require_key_edit()?;
        let delta = plan_euler_filter(self.doc(), tracks, options)?;
        if delta.forward_ops.is_empty() {
            return Ok(false);
        }
        Ok(self
            .host
            .apply_edit_from(Some(self.active), &delta, "Euler filter")?
            .is_some())
    }

    // --- dopesheet::studio SSOT queries ---

    /// Project the active pane's read-only studio toolbar state.
    pub fn toolbar_state(&self) -> ToolbarState {
        ToolbarState::from_session(self.view())
    }

    /// Aggregate multi-select inspection state (`Uniform` / `Mixed` / compound / clip / marker).
    pub fn inspect_selection(&self) -> SelectionInspection {
        InspectorModel::inspect(self.doc(), self.selection())
    }

    /// Query real-time direct-manipulation feedback for an active gesture (`0 B` allocation).
    pub fn active_drag_feedback(&self) -> Option<ActiveDragFeedback> {
        self.view().active_drag_feedback()
    }

    /// Format the active direct-manipulation gesture into a zero-allocation HUD capsule.
    pub fn drag_feedback_capsule(&self) -> Option<DragFeedbackCapsule> {
        let feedback = self.active_drag_feedback()?;
        Some(format_drag_feedback(self.doc(), self.viewport(), feedback))
    }

    /// Lock a right-click context menu model at canvas-local `local_px` in the active pane.
    pub fn context_menu_model(&self, local_px: (f32, f32)) -> Result<ContextMenuModel> {
        let mut model = ContextMenuModel::new();
        model.lock_target(self.doc(), self.view(), local_px)?;
        Ok(model)
    }

    /// Build the declarative menu entry tree for a previously locked [`ContextMenuModel`].
    pub fn context_menu_entries(&self, model: &ContextMenuModel) -> Vec<studio::MenuEntry> {
        let kind = model
            .locked()
            .map_or(studio::ContextKind::Empty, |locked| locked.kind);
        model.build_menu_entries(self.doc(), self.view(), kind)
    }

    /// Project the shared Undo/Redo history stack into a windowed [`HistoryPanelModel`].
    /// Pass `0` for `max_entries` to include every recorded entry.
    pub fn history_panel_model(&self, max_entries: usize) -> HistoryPanelModel {
        HistoryPanelModel::from_history(self.history(), max_entries)
    }
}
