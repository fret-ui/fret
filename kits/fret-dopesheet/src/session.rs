//! Document ownership, transport and reusable projections.

use crate::input::Capture;
#[cfg(feature = "gltf")]
use dopesheet::gltf;
#[cfg(feature = "otio")]
use dopesheet::otio;
use dopesheet::{
    ClipId, DocId, DopesheetWorkspace, MultiViewHost, SessionId, Tick, TickReal, TimelinePaneView,
    binary::{self, DecodeLimits},
    eval::EvalInterval,
    format::{StackLabel, format_playhead_readout},
    interaction::{
        InputOutcome, LoopMode, PlayState, PlaybackController, SelectionSet, SnapConfig,
        TimelineInput, TimelineSession,
    },
    model::{TimelineDoc, TrackFlags, TrackKind},
    nle::{self, TrimEdge},
    transaction::{EditDelta, HistoryStack},
    view::{TimelineViewSnapshot, ViewMode, Viewport2D},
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

#[derive(Debug)]
enum Workspace {
    Single(Box<DopesheetWorkspace>),
    Shared {
        host: Box<MultiViewHost>,
        active: Box<TimelinePaneView>,
        others: Vec<TimelinePaneView>,
    },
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

pub(crate) fn validate_viewport(v: &Viewport2D) -> Result<()> {
    let layout = v.layout;
    if v.time_max()? <= v.time_min
        || v.scroll_y_px < 0.0
        || !v.px_per_tick().is_finite()
        || !(v.value_max - v.value_min).is_finite()
        || !layout.row_height_px.is_finite()
        || layout.row_height_px <= 0.0
        || !layout.ruler_height_px.is_finite()
        || layout.ruler_height_px < 0.0
        || !layout.header_width_px.is_finite()
        || layout.header_width_px < 0.0
        || matches!(v.mode, ViewMode::Split { split_ratio, .. } if !(0.1..=0.9).contains(&split_ratio))
    {
        return Err(dopesheet::CoreError::NonFiniteOrOutOfDomain("pane layout or span").into());
    }
    Ok(())
}

fn committed(mut doc: TimelineDoc) -> Result<TimelineDoc> {
    if doc.preview().active_lease().is_some() {
        doc.invalidate_preview()?;
    }
    Ok(doc)
}

/// One document, history and transport. Each pane retains its own selection and viewport.
/// Opening or reloading keeps committed data and discards external preview leases.
/// Rebuild snapshots after changes, before painting or publishing visible rows.
#[derive(Debug)]
pub struct DopesheetSession {
    workspace: Workspace,
    pub(crate) capture: Option<Capture>,
}

impl DopesheetSession {
    /// Create an empty single-view workspace.
    pub fn new(id: DocId, viewport: Viewport2D) -> Result<Self> {
        Self::from_doc(TimelineDoc::new(id), viewport)
    }

    /// Open an existing timeline with an empty history.
    pub fn from_doc(doc: TimelineDoc, viewport: Viewport2D) -> Result<Self> {
        validate_viewport(&viewport)?;
        let doc = committed(doc)?;
        Ok(Self {
            workspace: Workspace::Single(Box::new(DopesheetWorkspace::from_doc(doc, viewport))),
            capture: None,
        })
    }

    /// Start a shared host with its first pane active.
    pub fn multi_view(doc: TimelineDoc, viewport: Viewport2D) -> Result<Self> {
        validate_viewport(&viewport)?;
        let host = Box::new(MultiViewHost::from_doc(committed(doc)?));
        let active = Box::new(host.create_pane(viewport));
        Ok(Self {
            workspace: Workspace::Shared {
                host,
                active,
                others: Vec::new(),
            },
            capture: None,
        })
    }

    /// Replace the document, discarding history, previews, selections and transport.
    /// Preserves layouts with fresh shared pane IDs. Returns whether to release capture.
    pub fn reload(&mut self, doc: TimelineDoc) -> Result<bool> {
        let doc = committed(doc)?;
        let viewport = *self.viewport();
        match &mut self.workspace {
            Workspace::Single(w) => **w = DopesheetWorkspace::from_doc(doc, viewport),
            Workspace::Shared {
                host,
                active,
                others,
            } => {
                **host = MultiViewHost::from_doc(doc);
                **active = host.create_pane(viewport);
                for pane in others {
                    *pane = host.create_pane(pane.session().viewport);
                }
            }
        }
        Ok(self.capture.take().is_some())
    }

    /// ID targeted by input and projection.
    pub fn active_pane(&self) -> SessionId {
        self.view().id()
    }

    /// All current pane IDs, starting with the active pane.
    pub fn pane_ids(&self) -> impl Iterator<Item = SessionId> + '_ {
        let others = match &self.workspace {
            Workspace::Shared { others, .. } => others.as_slice(),
            Workspace::Single(_) => &[],
        };
        std::iter::once(self.active_pane()).chain(others.iter().map(|p| p.session().id()))
    }

    /// Attach another view to the shared host.
    pub fn add_pane(&mut self, viewport: Viewport2D) -> Result<SessionId> {
        let Workspace::Shared { host, others, .. } = &mut self.workspace else {
            return Err(DopesheetError::SingleView);
        };
        validate_viewport(&viewport)?;
        let pane = host.create_pane(viewport);
        let id = pane.session().id();
        others.push(pane);
        Ok(id)
    }

    /// Close a pane, keeping at least one open. Returns whether to release capture.
    /// Closing the active pane cancels its gesture and focuses the last sibling.
    pub fn remove_pane(&mut self, id: SessionId) -> Result<bool> {
        let is_active = id == self.active_pane();
        let Workspace::Shared { others, .. } = &mut self.workspace else {
            return Err(if is_active {
                DopesheetError::LastPane
            } else {
                DopesheetError::UnknownPane(id)
            });
        };
        if !is_active {
            let index = others
                .iter()
                .position(|p| p.session().id() == id)
                .ok_or(DopesheetError::UnknownPane(id))?;
            others.remove(index);
            return Ok(false);
        }
        let next = others
            .last()
            .ok_or(DopesheetError::LastPane)?
            .session()
            .id();
        let release = self.capture.is_some();
        if release {
            crate::input::blur(self)?;
        }
        self.activate_pane(next)?;
        if let Workspace::Shared { others, .. } = &mut self.workspace {
            others.pop();
        }
        Ok(release)
    }

    /// Change input focus after a gesture finishes.
    pub fn activate_pane(&mut self, id: SessionId) -> Result<()> {
        if id == self.active_pane() {
            return Ok(());
        }
        self.require_idle()?;
        if let Workspace::Shared {
            host,
            active,
            others,
        } = &mut self.workspace
            && let Some(pane) = others.iter_mut().find(|p| p.session().id() == id)
        {
            pane.sync_session(host)?;
            std::mem::swap(active.as_mut(), pane);
            return Ok(());
        }
        Err(DopesheetError::UnknownPane(id))
    }

    /// Canonical data, including the engine-managed preview workspace.
    pub fn doc(&self) -> &TimelineDoc {
        match &self.workspace {
            Workspace::Single(w) => w.doc(),
            Workspace::Shared { host, .. } => host.doc(),
        }
    }

    /// Active interaction state and overlays.
    pub fn view(&self) -> &TimelineSession {
        match &self.workspace {
            Workspace::Single(w) => w.session(),
            Workspace::Shared { active, .. } => active.session(),
        }
    }

    pub(crate) fn view_mut(&mut self) -> &mut TimelineSession {
        match &mut self.workspace {
            Workspace::Single(w) => w.session_mut(),
            Workspace::Shared { active, .. } => active.session_mut(),
        }
    }

    /// Active transform, excluding the host outliner.
    pub fn viewport(&self) -> &Viewport2D {
        &self.view().viewport
    }

    /// Replace the active viewport after validating its canvas and time extent.
    pub fn set_viewport(&mut self, viewport: Viewport2D) -> Result<()> {
        self.require_idle()?;
        validate_viewport(&viewport)?;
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

    /// Switch layouts while preserving the horizontal transform.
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

    /// Rebuild the active view using retained buffers.
    pub fn rebuild_snapshot(&mut self) -> Result<&TimelineViewSnapshot> {
        Ok(match &mut self.workspace {
            Workspace::Single(w) => w.rebuild_snapshot()?,
            Workspace::Shared { host, active, .. } => active.rebuild_snapshot(host)?,
        })
    }

    /// Last active pane projection, empty until rebuilt.
    pub fn snapshot(&self) -> &TimelineViewSnapshot {
        match &self.workspace {
            Workspace::Single(w) => w.snapshot(),
            Workspace::Shared { active, .. } => active.snapshot(),
        }
    }

    /// Project a sibling pane without disrupting focus or a live preview.
    pub fn rebuild_pane(&mut self, id: SessionId) -> Result<()> {
        if id == self.active_pane() {
            return self.rebuild_snapshot().map(|_| ());
        }
        if let Workspace::Shared { host, others, .. } = &mut self.workspace
            && let Some(pane) = others.iter_mut().find(|p| p.session().id() == id)
        {
            pane.rebuild_snapshot(host)?;
            return Ok(());
        }
        Err(DopesheetError::UnknownPane(id))
    }

    /// Refresh each projection once, including siblings observing an active drag.
    pub fn rebuild_all_panes(&mut self) -> Result<()> {
        self.rebuild_snapshot()?;
        if let Workspace::Shared { host, others, .. } = &mut self.workspace {
            for pane in others {
                pane.rebuild_snapshot(host)?;
            }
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
        if id == self.active_pane() {
            return Ok(self.active_projection());
        }
        if let Workspace::Shared { host, others, .. } = &self.workspace
            && let Some(pane) = others.iter().find(|p| p.session().id() == id)
        {
            return Ok(DopesheetPaneProjection {
                snapshot: pane.snapshot(),
                viewport: &pane.session().viewport,
                doc: host.doc(),
            });
        }
        Err(DopesheetError::UnknownPane(id))
    }

    /// Shared transport. Sibling panes sample it on activation or snapshot rebuild.
    pub fn playback(&self) -> &PlaybackController {
        &self.view().playback
    }

    fn set_transport(&mut self, playback: PlaybackController) {
        if let Workspace::Shared { host, .. } = &mut self.workspace {
            host.playback = playback;
        }
        self.view_mut().playback = playback;
    }

    /// Start advancing on host ticks.
    pub fn play(&mut self) {
        self.set_transport(PlaybackController {
            state: PlayState::Playing,
            ..*self.playback()
        });
    }

    /// Freeze the playhead.
    pub fn pause(&mut self) {
        self.set_transport(PlaybackController {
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

    /// Set the loop window for all panes.
    pub fn set_loop_mode(&mut self, loop_mode: LoopMode) {
        self.set_transport(PlaybackController {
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
        self.set_transport(p);
        interval
    }

    /// Step by signed frames at the document's rational frame rate.
    pub fn step_frames(&mut self, delta: i64) -> Result<EvalInterval> {
        let mut p = *self.playback();
        let interval = p.step_frame(self.doc().timebase(), delta)?;
        self.set_transport(p);
        Ok(interval)
    }

    /// Advance once per host frame. Reject negative, non-finite or unrepresentable durations.
    pub fn advance_playback(&mut self, dt_secs: f64) -> Result<EvalInterval> {
        if !dt_secs.is_finite() || dt_secs < 0.0 {
            return Err(dopesheet::CoreError::NonFiniteOrOutOfDomain("elapsed seconds").into());
        }
        Ok(match &mut self.workspace {
            Workspace::Single(w) => {
                let dt =
                    TickReal::try_from_f64(dt_secs * w.doc().timebase().ticks_per_second as f64)?;
                w.session_mut().playback.step(dt)
            }
            Workspace::Shared { host, active, .. } => {
                let interval = host.step_playback(dt_secs)?;
                active.session_mut().playback = host.playback;
                interval
            }
        })
    }

    pub(crate) fn readout(&self) -> StackLabel<96> {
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
        Ok(match &mut self.workspace {
            Workspace::Single(w) => w.handle_input(input)?,
            Workspace::Shared { host, active, .. } => {
                let mut outcome = active.handle_input(host, input)?;
                host.apply_input_outcome(active, &mut outcome)?;
                outcome
            }
        })
    }

    fn require_idle(&self) -> Result<()> {
        if self.capture.is_some() {
            Err(DopesheetError::Captured)
        } else {
            Ok(())
        }
    }

    /// Shared history including transaction labels.
    pub fn history(&self) -> &HistoryStack {
        match &self.workspace {
            Workspace::Single(w) => w.history(),
            Workspace::Shared { host, .. } => host.history(),
        }
    }

    /// Whether an undo entry exists.
    pub fn can_undo(&self) -> bool {
        self.history().undo_label().is_some()
    }

    /// Whether a redo entry exists.
    pub fn can_redo(&self) -> bool {
        self.history().redo_label().is_some()
    }

    /// Undo one transaction, returning whether the document changed.
    pub fn undo(&mut self) -> Result<bool> {
        self.history_step(false)
    }

    /// Redo one transaction, returning whether the document changed.
    pub fn redo(&mut self) -> Result<bool> {
        self.history_step(true)
    }

    fn history_step(&mut self, redo: bool) -> Result<bool> {
        self.require_idle()?;
        let receipt = match &mut self.workspace {
            Workspace::Single(w) => {
                if redo {
                    w.redo()?
                } else {
                    w.undo()?
                }
            }
            Workspace::Shared { host, active, .. } => {
                let receipt = if redo { host.redo()? } else { host.undo()? };
                active.sync_session(host)?;
                receipt
            }
        };
        Ok(receipt.is_some())
    }

    /// Publish an external edit through the gesture history.
    pub fn apply_edit(&mut self, delta: &EditDelta, label: &str) -> Result<()> {
        self.require_idle()?;
        match &mut self.workspace {
            Workspace::Single(w) => w.apply_edit(delta, label)?,
            Workspace::Shared { host, active, .. } => {
                let receipt = host.apply_edit(delta, label)?;
                active
                    .session_mut()
                    .selection
                    .apply_track_survivor_map(&receipt.track_survivor_map);
                active.sync_session(host)?;
            }
        }
        Ok(())
    }

    fn skip_zero_delta(&self, id: ClipId, delta: i64) -> Result<bool> {
        if delta != 0 {
            return Ok(false);
        }
        self.require_idle()?;
        // A stationary slide needs no neighbors. Check the owning track and its
        // ancestors without building the planner's clip drafts or replacement ops.
        let doc = self.doc();
        let (owner, _) = doc.tracks().find(|(_, track)| {
            matches!(track.kind(), TrackKind::Clip(clips) if clips.clips().contains(&id))
        }).ok_or(dopesheet::CoreError::InvalidHandle("clip"))?;
        if let Some(locked) = std::iter::once(owner)
            .chain(doc.ancestors_of(owner))
            .find(|&track| {
                doc.track(track)
                    .is_some_and(|t| t.properties().flags.contains(TrackFlags::LOCKED))
            })
        {
            return Err(
                nle::PlanError::Blocked(nle::ConstraintBlocker::LockedTrack(locked)).into(),
            );
        }
        Ok(true)
    }

    /// Trim a clip edge by a signed timeline tick offset.
    pub fn trim_clip(&mut self, id: ClipId, edge: TrimEdge, delta: i64) -> Result<()> {
        if self.skip_zero_delta(id, delta)? {
            return Ok(());
        }
        self.apply_edit(
            &nle::plan_trim(self.doc(), id, edge, delta)?.delta,
            "Trim clip",
        )
    }

    /// Move source content without changing timeline placement.
    pub fn slip_clip(&mut self, id: ClipId, delta: i64) -> Result<()> {
        if self.skip_zero_delta(id, delta)? {
            return Ok(());
        }
        self.apply_edit(&nle::plan_slip(self.doc(), id, delta)?.delta, "Slip clip")
    }

    /// Move a clip together with its adjacent edit points.
    pub fn slide_clip(&mut self, id: ClipId, delta: i64) -> Result<()> {
        if self.skip_zero_delta(id, delta)? {
            return Ok(());
        }
        self.apply_edit(&nle::plan_slide(self.doc(), id, delta)?.delta, "Slide clip")
    }

    /// Split at an absolute tick, returning the resulting identities.
    pub fn split_clip(&mut self, id: ClipId, at: Tick) -> Result<Vec<nle::SplitRecord>> {
        let plan = nle::plan_split(self.doc(), id, at)?;
        self.apply_edit(&plan.delta, "Split clip")?;
        Ok(plan.splits)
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
