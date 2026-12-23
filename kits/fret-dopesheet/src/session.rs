//! Document ownership, transport and reusable projections.

use crate::input::Capture;
#[cfg(feature = "gltf")]
use dopesheet::gltf;
#[cfg(feature = "otio")]
use dopesheet::otio;
use dopesheet::{
    ClipFieldEdit, ClipId, DocId, KeyFieldEdit, KeyId, KeyMap, MarkerFieldEdit, MarkerId,
    MultiViewHost, PlaybackIntervals, SessionId, Tick, TickReal, TimelinePaneView, TrackId,
    binary::{self, DecodeLimits},
    eval::{CompiledCurvePlan, CurveEvalRequest, EvalInterval, EvalPolicy},
    format::{StackLabel, format_playhead_readout, format_ruler_tick},
    interaction::{
        EditCapabilities, InputOutcome, LoopMode, PlayState, PlaybackController, SelectionSet,
        SnapConfig, TimelineCommand, TimelineInput, TimelineSession,
    },
    model::TimelineDoc,
    nle::{self, TrimEdge},
    transaction::{CoalesceKey, CommitSummary, EditDelta, HistoryLimits, HistoryStack},
    view::{RowHeightPolicy, TimelineViewSnapshot, UpdatedLayers, ViewMode, Viewport2D},
};
use fret_canvas::{SelectionMatch, SelectionRect};

/// Failure to load, edit or present a timeline.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum DopesheetError {
    /// Invalid data, transform or time.
    #[error(transparent)]
    Core(#[from] dopesheet::CoreError),
    /// A gesture or nonlinear edit could not be planned.
    #[error(transparent)]
    Edit(#[from] nle::PlanError),
    /// The pane does not belong to this session.
    #[error("unknown timeline pane {0:?}")]
    UnknownPane(SessionId),
    /// A session always needs a pane for input and transport.
    #[error("cannot remove the final timeline pane")]
    LastPane,
    /// Additional panes require a shared host.
    #[error("single-view workspace")]
    SingleView,
    /// Finish or cancel the pointer gesture before making external edits.
    #[error("a timeline gesture is active")]
    Captured,
    /// glTF animation conversion failed.
    #[cfg(feature = "gltf")]
    #[error(transparent)]
    Gltf(#[from] gltf::GltfError),
    /// OpenTimelineIO interchange failed.
    #[cfg(feature = "otio")]
    #[error(transparent)]
    Otio(#[from] otio::OtioError),
}

type Result<T> = std::result::Result<T, DopesheetError>;

/// Intersect independent decoding budgets. Neither policy can relax the other.
pub fn tighten_decode_limits(a: DecodeLimits, b: DecodeLimits) -> DecodeLimits {
    DecodeLimits {
        max_input_bytes: a.max_input_bytes.min(b.max_input_bytes),
        max_tracks: a.max_tracks.min(b.max_tracks),
        max_total_keys: a.max_total_keys.min(b.max_total_keys),
        max_total_clips: a.max_total_clips.min(b.max_total_clips),
        max_total_markers: a.max_total_markers.min(b.max_total_markers),
        max_modifiers_per_track: a.max_modifiers_per_track.min(b.max_modifiers_per_track),
        max_string_bytes: a.max_string_bytes.min(b.max_string_bytes),
        max_peak_memory_bytes: a.max_peak_memory_bytes.min(b.max_peak_memory_bytes),
        max_validation_work_units: a.max_validation_work_units.min(b.max_validation_work_units),
    }
}

/// Immutable inputs to one renderer. Rebuild the desired panes before borrowing any.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub struct DopesheetPaneProjection<'a> {
    /// Last rebuilt geometry for this pane.
    pub snapshot: &'a TimelineViewSnapshot,
    /// Layout and zoom used by this pane.
    pub viewport: &'a Viewport2D,
    /// Shared document, including any live preview.
    pub doc: &'a TimelineDoc,
}

/// One document, history and transport shared by all panes.
///
/// Each pane owns its viewport, scroll position and selection. When a published
/// edit (including quantization with `OverwriteExisting`) merges keys, every
/// pane selecting a removed key follows its survivor on that track. Unrelated
/// selections stay local. Only the initiating pane follows view-specific
/// mappings such as selecting a duplicate. Publish merges with [Self::apply_edit]
/// so the host can remap keys before pruning stale handles.
///
/// Opening or reloading keeps committed data and discards external preview leases.
/// Rebuild snapshots after changes, before painting or publishing visible rows.
#[derive(Debug)]
pub struct DopesheetSession {
    host: Box<MultiViewHost>,
    eval_policy: EvalPolicy,
    active: SessionId,
    multi_view: bool,
    explicit_key_maps: smallvec::SmallVec<[SessionId; 4]>,
    // Rebuilding needs exclusive host access after iterating its pane IDs.
    rebuild_ids: smallvec::SmallVec<[SessionId; 4]>,
    pub(crate) capture: Option<Capture>,
}

impl DopesheetSession {
    /// Create an empty single-view workspace.
    pub fn new(id: DocId, viewport: Viewport2D) -> Result<Self> {
        Self::from_doc(TimelineDoc::new(id), viewport)
    }

    /// Open an existing timeline with an empty history.
    pub fn from_doc(doc: TimelineDoc, viewport: Viewport2D) -> Result<Self> {
        Self::open(doc, viewport, false)
    }

    /// Start a shared host with its first pane active.
    pub fn multi_view(doc: TimelineDoc, viewport: Viewport2D) -> Result<Self> {
        Self::open(doc, viewport, true)
    }

    fn open(doc: TimelineDoc, viewport: Viewport2D, multi_view: bool) -> Result<Self> {
        viewport.validate_for_projection()?;
        let mut host = Box::new(MultiViewHost::from_doc(doc)?);
        let active = host.create_pane(viewport)?;
        Ok(Self {
            host,
            eval_policy: EvalPolicy::playback(),
            active,
            multi_view,
            explicit_key_maps: Default::default(),
            rebuild_ids: Default::default(),
            capture: None,
        })
    }

    /// Replace the document, discarding history, previews, selections and transport.
    /// Preserves pane IDs, focus and layouts. Returns whether to release capture.
    pub fn reload(&mut self, doc: TimelineDoc) -> Result<bool> {
        self.host.reload_doc(doc)?;
        Ok(self.capture.take().is_some())
    }

    /// ID targeted by input and projection.
    pub fn active_pane(&self) -> SessionId {
        self.active
    }

    /// All current pane IDs, starting with the active pane.
    pub fn pane_ids(&self) -> impl Iterator<Item = SessionId> + '_ {
        std::iter::once(self.active).chain(self.host.pane_ids().filter(|&id| id != self.active))
    }

    /// Number of live panes, including the active pane.
    pub fn pane_count(&self) -> usize {
        self.host.pane_count()
    }

    /// Attach another view to the shared host.
    pub fn add_pane(&mut self, viewport: Viewport2D) -> Result<SessionId> {
        if !self.multi_view {
            return Err(DopesheetError::SingleView);
        }
        viewport.validate_for_projection()?;
        Ok(self.host.create_pane(viewport)?)
    }

    /// Close a pane, keeping at least one open. Returns whether to release capture.
    /// Closing the active pane cancels its gesture and focuses the last sibling.
    pub fn remove_pane(&mut self, id: SessionId) -> Result<bool> {
        if id == self.active && self.pane_count() == 1 {
            return Err(DopesheetError::LastPane);
        }
        if !self.host.close_pane(id)? {
            return Err(DopesheetError::UnknownPane(id));
        }
        self.explicit_key_maps.retain(|pane| *pane != id);
        if id == self.active {
            self.active = self
                .host
                .pane_ids()
                .last()
                .expect("at least one pane remains");
            return Ok(self.capture.take().is_some());
        }
        Ok(false)
    }

    /// Change input focus after a gesture finishes.
    pub fn activate_pane(&mut self, id: SessionId) -> Result<()> {
        if id != self.active {
            self.require_idle()?;
            self.pane(id)?;
            self.active = id;
        }
        Ok(())
    }

    fn pane(&self, id: SessionId) -> Result<&TimelinePaneView> {
        self.host.pane(id).ok_or(DopesheetError::UnknownPane(id))
    }

    /// Canonical data, including the engine-managed preview workspace.
    pub fn doc(&self) -> &TimelineDoc {
        self.host.doc()
    }

    /// Borrow the idle document for out-of-history changes. Call
    /// [Self::reconcile_external_doc_edit] before reading panes again. Direct
    /// changes carry no survivor map. Use [Self::apply_edit] for key merges.
    pub fn doc_mut(&mut self) -> Result<&mut TimelineDoc> {
        self.require_idle()?;
        Ok(self.host.doc_mut())
    }

    /// Synchronize all panes after [Self::doc_mut] and discard disconnected history.
    pub fn reconcile_external_doc_edit(&mut self) -> Result<()> {
        self.require_idle()?;
        Ok(self.host.reconcile_external_doc_edit()?)
    }

    /// Active interaction state and overlays.
    pub fn view(&self) -> &TimelineSession {
        self.host
            .pane(self.active)
            .expect("live active pane")
            .session()
    }

    pub(crate) fn view_mut(&mut self) -> &mut TimelineSession {
        self.host
            .pane_mut(self.active)
            .expect("live active pane")
            .session_mut()
    }

    /// Active transform, excluding the host outliner.
    pub fn viewport(&self) -> &Viewport2D {
        &self.view().viewport
    }

    /// Replace the active viewport after validating its canvas and time extent.
    pub fn set_viewport(&mut self, viewport: Viewport2D) -> Result<()> {
        self.require_idle()?;
        viewport.validate_for_projection()?;
        self.view_mut().viewport = viewport;
        Ok(())
    }

    /// Apply the full layout size before rebuilding. Scissors never change this size.
    pub fn set_viewport_size(&mut self, width: f32, height: f32) -> Result<()> {
        if self.viewport().canvas_px == (width, height) {
            return Ok(());
        }
        self.set_viewport(Viewport2D {
            canvas_px: (width, height),
            ..*self.viewport()
        })
    }

    /// Active dope sheet, graph editor or split layout.
    pub fn view_mode(&self) -> ViewMode {
        self.viewport().mode
    }

    /// Switch layouts while preserving the horizontal transform. Use
    /// [Viewport2D::clamp_split_ratio] to constrain interactive splitter input first.
    pub fn set_view_mode(&mut self, mode: ViewMode) -> Result<()> {
        self.set_viewport(Viewport2D {
            mode,
            ..*self.viewport()
        })
    }

    /// Configure time and value snapping in this pane.
    pub fn set_snap_config(&mut self, config: SnapConfig) {
        self.view_mut().snap_config = config;
    }

    /// Choose how row heights are resolved in the active pane. An anchor preserves the row
    /// under a canvas-local Y coordinate while changing its height.
    pub fn set_row_height_policy(
        &mut self,
        policy: RowHeightPolicy,
        anchor_y_px: Option<f32>,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .set_row_height_policy(self.active, policy, anchor_y_px)?)
    }

    /// Set or clear a logical-pixel height override for one track in the active pane.
    pub fn set_track_row_height(
        &mut self,
        track: TrackId,
        height_px: Option<f32>,
        anchor_y_px: Option<f32>,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .set_track_row_height(self.active, track, height_px, anchor_y_px)?)
    }

    /// Replace all shortcuts in the active pane, including the editor's clip shortcuts.
    /// Escape still cancels an active pointer capture.
    pub fn set_key_map(&mut self, map: KeyMap) -> Result<()> {
        self.require_idle()?;
        self.host.set_key_map(self.active, map)?;
        if self.uses_default_shortcuts() {
            self.explicit_key_maps.push(self.active);
        }
        Ok(())
    }

    pub(crate) fn uses_default_shortcuts(&self) -> bool {
        !self.explicit_key_maps.contains(&self.active)
    }

    /// Show or hide the active pane's handles for retiming selected keys.
    pub fn set_retime_cage_enabled(&mut self, enabled: bool) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.set_retime_cage_enabled(self.active, enabled)?)
    }

    /// Execute a semantic toolbar command independently of the active keyboard map.
    pub fn execute_command(&mut self, command: TimelineCommand) -> Result<InputOutcome> {
        self.require_idle()?;
        Ok(self.host.execute_command(self.active, command)?)
    }

    /// Toggle a group, clamp scrolling and update the retime cage.
    pub fn toggle_collapsed(&mut self, track: dopesheet::TrackId) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.toggle_collapsed(self.active, track)?)
    }

    /// Scroll the active pane's track headers and sheet together in logical pixels.
    pub fn scroll_tracks(&mut self, delta_px: f32) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.scroll_tracks(self.active, delta_px)?)
    }

    /// Stable handles selected in this pane.
    pub fn selection(&self) -> &SelectionSet {
        &self.view().selection
    }

    /// Live canvas-local marquee for host overlays and custom clip content.
    pub fn marquee(&self) -> Option<SelectionRect> {
        let rect = self.view().overlay_input().selection_rect?;
        SelectionRect::from_corners(
            [rect.min_x, rect.min_y],
            [rect.max_x, rect.max_y],
            SelectionMatch::Intersects,
        )
    }

    /// Total selected tracks, keys, clips and markers.
    pub fn selection_count(&self) -> usize {
        let s = self.selection();
        s.tracks.len() + s.keys.len() + s.clips.len() + s.markers.len()
    }

    /// Refresh the active pane and report the layers written by incremental projection.
    pub fn update_snapshot(&mut self) -> Result<(UpdatedLayers, &TimelineViewSnapshot)> {
        Ok(self.host.update_snapshot(self.active)?)
    }

    /// Refresh the active view, reusing geometry on playhead-only changes.
    pub fn rebuild_snapshot(&mut self) -> Result<&TimelineViewSnapshot> {
        Ok(self.update_snapshot()?.1)
    }

    /// Last active pane projection, empty until rebuilt.
    pub fn snapshot(&self) -> &TimelineViewSnapshot {
        self.host
            .pane(self.active)
            .expect("live active pane")
            .snapshot()
    }

    /// Project a sibling pane without disrupting focus or a live preview.
    pub fn rebuild_pane(&mut self, id: SessionId) -> Result<()> {
        self.pane(id)?;
        self.host.update_snapshot(id)?;
        Ok(())
    }

    /// Refresh each projection once, including siblings observing an active drag.
    pub fn rebuild_all_panes(&mut self) -> Result<()> {
        self.rebuild_ids.clear();
        self.rebuild_ids.extend(self.host.pane_ids());
        for &id in &self.rebuild_ids {
            self.host.update_snapshot(id)?;
        }
        Ok(())
    }

    /// Borrow the active pane without changing focus or rebuilding.
    pub fn active_projection(&self) -> DopesheetPaneProjection<'_> {
        DopesheetPaneProjection {
            snapshot: self.snapshot(),
            viewport: self.viewport(),
            doc: self.doc(),
        }
    }

    /// Borrow any pane alongside other projections from this frame.
    pub fn pane_projection(&self, id: SessionId) -> Result<DopesheetPaneProjection<'_>> {
        let pane = self.pane(id)?;
        Ok(DopesheetPaneProjection {
            snapshot: pane.snapshot(),
            viewport: &pane.session().viewport,
            doc: self.host.doc(),
        })
    }

    /// Shared transport, mirrored to every pane on each change.
    pub fn playback(&self) -> &PlaybackController {
        &self.host.playback
    }

    /// Start advancing on host ticks.
    pub fn play(&mut self) {
        self.host.set_playback(PlaybackController {
            state: PlayState::Playing,
            ..*self.playback()
        });
    }

    /// Freeze the playhead.
    pub fn pause(&mut self) {
        self.host.set_playback(PlaybackController {
            state: PlayState::Paused,
            ..*self.playback()
        });
    }

    /// Switch between playing and paused.
    pub fn toggle_playback(&mut self) {
        if self.is_playing() {
            self.pause()
        } else {
            self.play()
        }
    }

    /// Whether the host should schedule another tick.
    pub fn is_playing(&self) -> bool {
        self.playback().state == PlayState::Playing
    }

    /// Whether this session needs another time sample from its host.
    pub fn needs_tick(&self) -> bool {
        self.is_playing()
    }

    /// Set the loop window for all panes.
    pub fn set_loop_mode(&mut self, loop_mode: LoopMode) {
        self.host.set_playback(PlaybackController {
            loop_mode,
            ..*self.playback()
        });
    }

    /// Current sub-tick position.
    pub fn playhead(&self) -> TickReal {
        self.playback().playhead
    }

    /// Seek to an integral or fractional tick.
    pub fn set_playhead(&mut self, tick: impl Into<TickReal>) -> EvalInterval {
        let mut p = *self.playback();
        let interval = p.seek(tick.into());
        self.host.set_playback(p);
        interval
    }

    /// Step by signed frames at the document's rational frame rate.
    pub fn step_frames(&mut self, delta: i64) -> Result<EvalInterval> {
        let mut p = *self.playback();
        let interval = p.step_frame(self.doc().timebase(), delta)?;
        self.host.set_playback(p);
        Ok(interval)
    }

    /// Advance once per host frame. Reject negative, non-finite or unrepresentable durations.
    pub fn advance_playback(&mut self, dt_secs: f64) -> Result<EvalInterval> {
        Ok(self.host.step_playback(dt_secs)?)
    }

    /// Advance the shared clock once and start an ordered frame report.
    /// Append any later [Self::set_playhead], [Self::step_frames] or
    /// [crate::DopesheetOutcome::playback_interval] traversals with
    /// [PlaybackIntervals::push]. The first two intervals fit inline.
    pub fn step_playback(&mut self, dt_secs: f64) -> Result<PlaybackIntervals> {
        let mut intervals = PlaybackIntervals::default();
        intervals.push(self.advance_playback(dt_secs)?);
        Ok(intervals)
    }

    /// Format an arbitrary tick in the active ruler units, for example for a tooltip.
    pub fn ruler_label(&self, tick: Tick) -> StackLabel<64> {
        let mut label = StackLabel::new();
        format_ruler_tick(
            self.doc().timebase(),
            self.viewport().ruler_mode,
            tick,
            &mut label,
        );
        label
    }

    /// Format the sub-tick playhead in the active ruler units without allocating.
    pub fn readout(&self) -> StackLabel<96> {
        let mut label = StackLabel::new();
        format_playhead_readout(
            self.doc().timebase(),
            self.viewport().ruler_mode,
            self.playhead(),
            &mut label,
        );
        label
    }

    pub(crate) fn dispatch(&mut self, input: TimelineInput) -> Result<InputOutcome> {
        // MultiViewHost settles the single pending action and returns the published receipt.
        Ok(self.host.editor(self.active)?.dispatch_input(input)?)
    }

    pub(crate) fn with_read_only_input(
        &mut self,
        route: impl FnOnce(&mut Self) -> Result<InputOutcome>,
    ) -> Result<InputOutcome> {
        let capabilities = self.view().edit_capabilities();
        let read_only = capabilities & EditCapabilities::read_only();
        self.host.set_edit_capabilities(self.active, read_only)?;
        let result = route(self);
        self.host.set_edit_capabilities(self.active, capabilities)?;
        result
    }

    fn require_idle(&self) -> Result<()> {
        if self.capture.is_some() {
            Err(DopesheetError::Captured)
        } else {
            Ok(())
        }
    }

    /// Policy used for newly compiled curve plans. Defaults to playback filtering.
    pub fn eval_policy(&self) -> EvalPolicy {
        self.eval_policy
    }

    /// Choose playback or export filtering for subsequent curve compilations.
    pub fn set_eval_policy(&mut self, policy: EvalPolicy) {
        self.eval_policy = policy;
    }

    /// Compile a reusable curve plan for the current document revision.
    pub fn compile_curves(
        &self,
        requests: &[CurveEvalRequest],
        output_len: usize,
    ) -> Result<CompiledCurvePlan> {
        Ok(CompiledCurvePlan::compile_with_policy(
            self.doc(),
            requests,
            output_len,
            self.eval_policy,
        )?)
    }

    /// Apply the entry and byte budgets to the shared undo and redo chain.
    pub fn set_history_limits(&mut self, limits: HistoryLimits) {
        self.host.set_history_limits(limits);
    }

    /// Shared history including transaction labels.
    pub fn history(&self) -> &HistoryStack {
        self.host.history()
    }

    /// Most recent successful engine publication, including its label and affected entities.
    pub fn last_commit(&self) -> Option<&CommitSummary> {
        self.host.last_commit()
    }

    /// Close the current coalescing group at the end of a continuous inspector edit.
    pub fn break_history_coalescing(&mut self) {
        self.host.break_history_coalescing();
    }

    /// Edit a curve key field through the same history as canvas gestures.
    pub fn apply_key_field_edit(
        &mut self,
        track: TrackId,
        key: KeyId,
        edit: KeyFieldEdit,
        coalesce: Option<CoalesceKey>,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .apply_key_field_edit(self.active, track, key, edit, coalesce)?
            .is_some())
    }

    /// Edit a clip field. A fade envelope of `None` clears the custom fade shape.
    pub fn apply_clip_field_edit(
        &mut self,
        clip: ClipId,
        edit: ClipFieldEdit,
        coalesce: Option<CoalesceKey>,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .apply_clip_field_edit(self.active, clip, edit, coalesce)?
            .is_some())
    }

    /// Edit a point or range marker field and publish it to every pane.
    pub fn apply_marker_field_edit(
        &mut self,
        marker: MarkerId,
        edit: MarkerFieldEdit,
        coalesce: Option<CoalesceKey>,
    ) -> Result<bool> {
        self.require_idle()?;
        Ok(self
            .host
            .apply_marker_field_edit(self.active, marker, edit, coalesce)?
            .is_some())
    }

    /// Whether an undo entry exists.
    pub fn can_undo(&self) -> bool {
        self.host.can_undo()
    }

    /// Whether a redo entry exists.
    pub fn can_redo(&self) -> bool {
        self.host.can_redo()
    }

    /// Undo one transaction, returning whether the document changed.
    pub fn undo(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.undo()?.is_some())
    }

    /// Redo one transaction, returning whether the document changed.
    pub fn redo(&mut self) -> Result<bool> {
        self.require_idle()?;
        Ok(self.host.redo()?.is_some())
    }

    /// Emit the original typed operations only after the active pane's edit commits.
    pub fn apply_edit_with_announcement<'a>(
        &mut self,
        delta: &'a EditDelta,
        label: &str,
        emit: impl FnOnce(crate::DopesheetA11yEvent<'a>),
    ) -> Result<()> {
        let head = self.doc().history_head();
        self.apply_edit(delta, label)?;
        if self.doc().history_head() != head {
            emit(crate::DopesheetA11yEvent::Edit(delta));
        }
        Ok(())
    }

    /// Publish an edit from the active pane through shared history.
    pub fn apply_edit(&mut self, delta: &EditDelta, label: &str) -> Result<()> {
        self.apply_edit_for_pane(self.active, delta, label)
    }

    /// Publish on behalf of a live pane without moving input focus. Only that
    /// pane receives selection mappings specific to the command's initiator.
    pub fn apply_edit_for_pane(
        &mut self,
        id: SessionId,
        delta: &EditDelta,
        label: &str,
    ) -> Result<()> {
        self.require_idle()?;
        self.pane(id)?;
        self.host.apply_edit_from(Some(id), delta, label)?;
        Ok(())
    }

    fn apply_plan(
        &mut self,
        outcome: nle::PlanOutcome,
        label: &str,
    ) -> Result<Vec<nle::SplitRecord>> {
        let Some(plan) = outcome.into_inner() else {
            self.require_idle()?;
            return Ok(Vec::new());
        };
        self.apply_edit(&plan.delta, label)?;
        Ok(plan.splits)
    }

    /// Trim a clip edge by a signed timeline tick offset.
    pub fn trim_clip(&mut self, id: ClipId, edge: TrimEdge, delta: i64) -> Result<()> {
        self.apply_plan(nle::plan_trim(self.doc(), id, edge, delta)?, "Trim clip")?;
        Ok(())
    }

    /// Move source content without changing timeline placement.
    pub fn slip_clip(&mut self, id: ClipId, delta: i64) -> Result<()> {
        self.apply_plan(nle::plan_slip(self.doc(), id, delta)?, "Slip clip")?;
        Ok(())
    }

    /// Move a clip together with its adjacent edit points.
    pub fn slide_clip(&mut self, id: ClipId, delta: i64) -> Result<()> {
        self.apply_plan(nle::plan_slide(self.doc(), id, delta)?, "Slide clip")?;
        Ok(())
    }

    /// Split at an absolute tick, returning the resulting identities.
    pub fn split_clip(&mut self, id: ClipId, at: Tick) -> Result<Vec<nle::SplitRecord>> {
        self.apply_plan(nle::plan_split(self.doc(), id, at)?, "Split clip")
    }

    /// Encode committed content as a .dsbin archive.
    pub fn encode_binary(&self) -> Result<Vec<u8>> {
        Ok(binary::encode_doc(self.doc())?)
    }

    /// Decode under explicit host budgets and open a fresh single-view session.
    pub fn decode_binary(bytes: &[u8], limits: DecodeLimits) -> Result<Self> {
        Self::from_doc(
            binary::decode_doc_with_limits(bytes, limits)?,
            Viewport2D::default(),
        )
    }

    /// Load embedded glTF animation channels and their binding report.
    #[cfg(feature = "gltf")]
    pub fn import_gltf(json: &str, id: DocId) -> Result<(Self, gltf::GltfImportReport)> {
        let (doc, report) = gltf::import_gltf_json(json, id)?;
        Ok((Self::from_doc(doc, Viewport2D::default())?, report))
    }

    /// Export committed channels with host-provided bindings.
    #[cfg(feature = "gltf")]
    pub fn export_gltf(
        &self,
        metadata: &gltf::GltfMetadata,
    ) -> Result<(String, gltf::GltfExportReport)> {
        Ok(gltf::export_gltf_json(self.doc(), metadata)?)
    }

    /// Load an OpenTimelineIO timeline and conversion report.
    #[cfg(feature = "otio")]
    pub fn import_otio(json: &str, id: DocId) -> Result<(Self, otio::ImportReport)> {
        let (doc, report) = otio::import_otio_json(json, id)?;
        Ok((Self::from_doc(doc, Viewport2D::default())?, report))
    }

    /// Export committed clips and markers to OpenTimelineIO.
    #[cfg(feature = "otio")]
    pub fn export_otio(&self) -> Result<(String, otio::ExportReport)> {
        Ok(otio::export_otio_json(self.doc())?)
    }
}
