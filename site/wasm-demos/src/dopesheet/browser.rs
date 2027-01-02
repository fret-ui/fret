//! Hostless animation studio, shared by native tests and the two browser presenters.
use crate::{
    frame::{PresentableFrame, Size, next_frame_source_id},
    input,
};
use fret_canvas::{CanvasMaterials, Painter2D, Stroke};
use fret_core::{
    FrameClockSample, WakeDemand,
    input::{PointerPhase, ScrollPhase, ShortcutPlatform},
    paint::PaintCache,
};
use fret_data::{
    frame::SurfaceFrame,
    runtime::{BundleMountOptions, FretBundle},
};
use fret_dopesheet::DopesheetStyle;
use fret_render::DamageRegion;
use serde::Serialize;
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[cfg(target_arch = "wasm32")]
#[path = "renderer.rs"]
mod renderer;
#[path = "scene.rs"]
mod scene;

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
include!(concat!(env!("OUT_DIR"), "/dopesheet_editor.rs"));
const BUNDLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dopesheet.fretb"));

pub(super) struct HostedSurface {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    root: NodeId,
    text: TextLayoutCache,
    paint: PaintCache,
    list: DrawList,
}
impl HostedSurface {
    fn runtime(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame::new(
                &mut self.tree,
                &mut self.store,
                &mut self.text,
                &mut self.paint,
                &mut self.list,
            ),
            &mut self.controls,
        )
    }
}

// The native routing and overlay hooks address panes by index. A web view
// projects both halves of Split through one canvas and one selection.
struct Editor {
    session: DopesheetSession,
    panes: [Pane; 1],
    painting: usize,
    input: DopesheetInput,
    intervals: PlaybackIntervals,
    cues: CueFeed,
    gesture: Option<Gesture>,
}

impl Editor {
    fn refresh(&mut self, i: usize) -> Result<()> {
        self.session.rebuild_snapshot()?;
        self.panes[i].dirty = true;
        Ok(())
    }
    fn flush(&mut self, rt: &mut UiSurfaceRuntime<'_>) -> Result<()> {
        let pane = &mut self.panes[0];
        let (tree, store) = rt.frame.tree_store_mut();
        let target = pane.target.node();
        let size = tree
            .bounds(target)
            .filter(|r| r.width > 0. && r.height > 0.)
            .map(|r| (r.width, r.height))
            .filter(|size| *size != self.session.viewport().canvas_px);
        if let Some(owner) = self.gesture
            && (size.is_some() || !owner.owns(tree, target))
        {
            owner.release(tree, target);
            self.gesture = None;
            pane.hover = None;
            self.input.cancel(&mut self.session)?;
            self.session.rebuild_snapshot()?;
            pane.dirty = true;
        }
        if let Some((w, h)) = size {
            self.session.set_viewport_size(w, h)?;
            self.session.scroll_tracks(0.)?;
            self.session.rebuild_snapshot()?;
            pane.dirty = true;
        }
        if !self.intervals.is_empty() {
            let intervals = std::mem::take(&mut self.intervals);
            self.cues.dispatch(
                self.session.doc(),
                &intervals,
                self.session.view().read_view(),
                target,
                tree,
            )?;
        }
        pane.publisher.try_publish(&self.session, store)?;
        publish_tools(pane.keys, &self.cues, store);
        pane.rig.sync(&self.session, &pane.mount, tree)?;
        if std::mem::take(&mut pane.dirty) {
            tree.mark_dirty(target, DirtyFlags::PAINT);
        }
        rt.flush([&mut pane.mount])?;
        pane.binding = DopesheetPanes::bind(
            rt.frame.tree(),
            &pane.mount,
            pane.mount.named_node("canvas"),
        );
        pane.target = pane
            .binding
            .canvas(rt.frame.tree())
            .ok_or("lost animation canvas")?;
        Ok(())
    }
}

#[derive(Serialize)]
struct Telemetry<'a> {
    backend: &'static str,
    preset: &'static str,
    mode: &'static str,
    theme: &'static str,
    playing: bool,
    looping: bool,
    snapping: bool,
    selected: usize,
    timecode: &'a str,
    visible_curves: usize,
    draw_commands: usize,
    custom_materials: usize,
    draw_calls: Option<u32>,
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct DopesheetWeb {
    app: Editor,
    ui: HostedSurface,
    source: u64,
    size: Size,
    epoch: u64,
    last_raf_ns: Option<u64>,
    transport_sample: Option<(u64, u64)>,
    painted: u64,
    damage: DamageRegion,
    draw_calls: Option<u32>,
    theme: &'static str,
    dense: bool,
}

impl DopesheetWeb {
    fn mount(inter: &[u8], mono: &[u8], mac: bool, reduced: bool) -> Result<Self> {
        let mut text = TextLayoutCache::new();
        for font in [inter, mono] {
            if text.register_font_bytes(font) == 0 {
                return Err("Invalid animation studio font".into());
            }
        }
        let mut tree = UiTree::new();
        tree.set_cue_capacity(32);
        tree.set_shortcut_platform(if mac {
            ShortcutPlatform::MacOs
        } else {
            ShortcutPlatform::Control
        });
        tree.set_reduced_motion(reduced);
        let session = scene::session(false, (1040., 640.))?;
        let mut store = DataStore::new();
        let mut publisher = DopesheetMount::new(&mut store, "ds");
        let cues = CueFeed::default();
        publisher.try_publish(&session, &mut store)?;
        publish_tools(KeyPreset::Default, &cues, &mut store);
        let theme = store.path("ds.theme");
        store.try_set(theme, "dark".into())?;
        let paths = [
            "ds.theme",
            "ds.playhead_readout",
            "ds.playing",
            "ds.loop_enabled",
            "ds.snap_enabled",
            "ds.retime_enabled",
            "ds.can_retime",
            "ds.tool_mode",
            "ds.ruler_mode",
            "ds.ghost_curves_visible",
            "ds.key_preset",
            "ds.cue_label",
            "ds.cue_count",
            "ds.view_mode",
            "ds.fps",
            "ds.can_undo",
            "ds.can_redo",
            "ds.tracks",
            "ds.ruler_height_px",
            "ds.sheet_height_px",
            "ds.scroll_y_px",
            "ds.selection_count",
            "ds.selected_key",
        ]
        .map(|name| store.path(name));
        let tags = [CONTROL_TAGS, DOPESHEET_TAGS].concat();
        let assets: &[([u8; 16], &[u8])] =
            include!(concat!(env!("OUT_DIR"), "/dopesheet_icons.rs"));
        let icons = assets
            .iter()
            .map(|&(digest, bytes)| {
                Ok((
                    digest,
                    fret_render::Icon::from_svg_bytes(bytes).ok_or("Invalid timeline icon")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mount = FretBundle::from_fretb(BUNDLE, &Default::default())?.mount(
            "Pane",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(&tags)
                .with_record_fields(include!(concat!(env!("OUT_DIR"), "/dopesheet_records.rs")))
                .with_extern_paths(&paths)
                .with_actions(&[
                    "sheet.command",
                    "sheet.select",
                    "sheet.collapse",
                    "sheet.mute",
                    "sheet.lock",
                    "sheet.visibility",
                    "sheet.value",
                    "sheet.interpolation",
                    "sheet.tangent",
                ])
                .with(|o| {
                    o.capture_properties = true;
                    o.icons = &icons;
                }),
        )?;
        let root = mount.root();
        let mut controls = BaseRuntime::default();
        controls.attach_bundle(&mut tree, &mut store, &mount)?;
        let binding = DopesheetPanes::bind(&tree, &mount, mount.named_node("canvas"));
        let target = binding.canvas(&tree).ok_or("Missing animation canvas")?;
        let mut renderer = DopesheetRenderer::default();
        renderer.set_clip_painter(Some(Box::new(CutClipPainter)));
        let mut rig = RigMotion::default();
        rig.sync(&session, &mount, &mut tree)?;
        let pane = Pane {
            id: session.active_pane(),
            mount,
            publisher,
            binding,
            target,
            renderer,
            rig,
            keys: KeyPreset::Default,
            dirty: true,
            hover: None,
        };
        let mut paint = PaintCache::new();
        paint.enable_damage_tracking();
        Ok(Self {
            app: Editor {
                session,
                panes: [pane],
                painting: 0,
                input: DopesheetInput::new(),
                intervals: PlaybackIntervals::default(),
                cues,
                gesture: None,
            },
            ui: HostedSurface {
                tree,
                store,
                controls,
                root,
                text,
                paint,
                list: DrawList::new(),
            },
            source: next_frame_source_id(),
            size: Size::with_max_edge(1440., 800., 1., 4096),
            epoch: 0,
            last_raf_ns: None,
            transport_sample: None,
            painted: 0,
            damage: DamageRegion::FULL,
            draw_calls: None,
            theme: "dark",
            dense: false,
        })
    }

    fn attach(&mut self, materials: CanvasMaterials) {
        let pane = &mut self.app.panes[0];
        let gpu = &mut pane.renderer.gpu;
        // Device recovery may reuse IDs from the previous renderer.
        *gpu = gpu
            .with_materials(materials)
            .with_generation(gpu.generation.wrapping_add(1));
        pane.dirty = true;
        self.draw_calls = None;
    }
    fn dispatch(&mut self, event: InputEvent) -> Result<bool, String> {
        self.route_event(event).map_err(|e| e.to_string())
    }
    fn route_event(&mut self, event: InputEvent) -> Result<bool> {
        let ui = &mut self.ui;
        let app = &mut self.app;
        let (routed, interval) = app.route(0, ui, InputDeviceId::DEFAULT, &event)?;
        app.intervals.extend(interval);
        if routed && !matches!(event, InputEvent::WindowFocus(_)) {
            return Ok(true);
        }
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            Default::default(),
        );
        let batch = ui
            .runtime()
            .publish([&mut app.panes[0].mount], |_, _, _, _| {})?;
        for item in batch.into_published_actions() {
            if item.is_deliverable_in(&ui.tree)
                && let UiAction::Trigger {
                    action,
                    payload: Some(payload),
                    ..
                } = item.action
                && let Some(name) = ui.store.action_interner().resolve(action)
            {
                let interval = app.action(0, ui, name, &payload)?;
                app.intervals.extend(interval);
            }
        }
        Ok(response.consumed || routed)
    }
    fn frame(&self) -> PresentableFrame<'_> {
        PresentableFrame {
            source: self.source,
            size: self.size,
            painted: self.painted,
            list: &self.ui.list,
            text: &self.ui.text,
            damage: self.damage,
        }
    }
    fn snapshot(&self) -> Telemetry<'_> {
        let s = &self.app.session;
        let materials = self.app.panes[0].renderer.gpu.materials;
        Telemetry {
            backend: if materials.curve.is_some() {
                "WebGPU"
            } else {
                "Canvas2D"
            },
            preset: if self.dense { "dense" } else { "camera" },
            theme: self.theme,
            mode: match s.view_mode() {
                ViewMode::GraphEditor { .. } => "curve",
                ViewMode::Split { .. } => "split",
                _ => "sheet",
            },
            playing: s.is_playing(),
            looping: s.playback().loop_mode().range().is_some(),
            snapping: s.view().snap_config.enabled_time,
            selected: s.selection().keys.len(),
            timecode: self
                .ui
                .store
                .find_path("ds.playhead_readout")
                .and_then(|p| self.ui.store.get(p))
                .and_then(UiValue::as_str)
                .unwrap_or_default(),
            visible_curves: s.snapshot().curve_segments.len() + s.snapshot().m4_spans.len(),
            draw_commands: self.ui.list.commands().len(),
            custom_materials: usize::from(materials.segment.is_some())
                + usize::from(materials.curve.is_some()),
            draw_calls: self.draw_calls,
        }
    }
}
fn phase(name: &str) -> ScrollPhase {
    match name {
        "start" => ScrollPhase::Started,
        "end" => ScrollPhase::Ended,
        "cancel" => ScrollPhase::Cancelled,
        _ => ScrollPhase::Moved,
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl DopesheetWeb {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(inter: &[u8], mono: &[u8], mac: bool, reduced: bool) -> Result<Self, String> {
        Self::mount(inter, mono, mac, reduced).map_err(|e| e.to_string())
    }
    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) {
        let size = Size::with_max_edge(width, height, dpr, 4096);
        if self.size != size {
            self.size = size;
            self.ui
                .tree
                .mark_dirty(self.ui.root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
    }
    /// Advances the host monotonic clock before dispatching input out of a parked idle state
    /// without altering the frame-to-frame RAF delta tracked by [`Self::tick`].
    pub fn sync_clock(&mut self, now_ms: f64) {
        if now_ms.is_finite() && now_ms >= 0.0 {
            let now = (now_ms * 1e6) as u64;
            self.ui.tree.sample_frame_time(now);
            self.ui.controls.sample_timer_time(&self.ui.tree, now);
        }
    }
    pub fn command(&mut self, id: &str) -> Result<(), String> {
        let interval = self
            .app
            .action(0, &self.ui, "sheet.command", &id.into())
            .map_err(|e| e.to_string())?;
        self.app.intervals.extend(interval);
        Ok(())
    }
    pub fn set_mode(&mut self, mode: &str) -> Result<(), String> {
        match mode {
            "sheet" | "curve" | "split" => self.command(mode),
            _ => Err("Unknown timeline view".into()),
        }
    }
    pub fn set_theme(&mut self, name: &str) -> Result<(), String> {
        let (theme, style) = match name {
            "dark" => ("dark", DopesheetStyle::dark()),
            "light" => ("light", DopesheetStyle::light()),
            "contrast" => ("contrast", DopesheetStyle::high_contrast_dark()),
            _ => return Err("Unknown studio theme".into()),
        };
        let path = self.ui.store.path("ds.theme");
        self.ui
            .store
            .try_set(path, theme.into())
            .map_err(|e| e.to_string())?;
        self.theme = theme;
        self.app.panes[0].renderer.style = style;
        self.app.panes[0].dirty = true;
        Ok(())
    }
    pub fn set_preset(&mut self, name: &str) -> Result<(), String> {
        let dense = match name {
            "dense" => true,
            "camera" => false,
            _ => return Err("Unknown animation preset".into()),
        };
        let session = scene::session(dense, self.app.session.viewport().canvas_px)
            .map_err(|e| e.to_string())?;
        let pane = &mut self.app.panes[0];
        if let Some(owner) = self.app.gesture.take() {
            owner.release(&mut self.ui.tree, pane.target.node());
        }
        self.app.input = DopesheetInput::new();
        self.app.intervals = PlaybackIntervals::default();
        self.app.cues.reset();
        pane.id = session.active_pane();
        pane.hover = None;
        pane.keys = KeyPreset::Default;
        pane.dirty = true;
        self.app.session = session;
        self.dense = dense;
        self.last_raf_ns = None;
        Ok(())
    }
    pub fn pointer(
        &mut self,
        kind: &str,
        device: &str,
        id: u32,
        button: i16,
        sample: &[f32],
        modifiers: u8,
    ) -> Result<bool, String> {
        self.ui
            .tree
            .set_input_modifiers(input::modifiers(modifiers));
        let (xy, delta) = sample.split_at(sample.len().min(2));
        match input::pointer(kind, device, id, button, xy, delta) {
            Some(event) => self.dispatch(event),
            None => Ok(false),
        }
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, bits: u8) -> Result<bool, String> {
        self.ui.tree.set_input_modifiers(input::modifiers(bits));
        self.dispatch(
            PointerPhase::Wheel([dx, dy], input::modifiers(bits)).at(PointerId::Mouse, [x, y]),
        )
    }
    pub fn trackpad_scroll(
        &mut self,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        bits: u8,
        state: &str,
    ) -> Result<bool, String> {
        self.ui.tree.set_input_modifiers(input::modifiers(bits));
        self.dispatch(InputEvent::TrackpadScroll {
            id: PointerId::Mouse,
            point: [x, y],
            delta: [dx, dy],
            modifiers: input::modifiers(bits),
            phase: phase(state),
        })
    }
    pub fn pinch(&mut self, x: f32, y: f32, delta: f64, state: &str) -> Result<bool, String> {
        self.dispatch(InputEvent::Pinch {
            pointer: PointerId::Mouse,
            position: [x, y],
            delta,
            phase: phase(state),
        })
    }
    pub fn key_down(
        &mut self,
        key: &str,
        code: &str,
        bits: u8,
        repeat: bool,
    ) -> Result<bool, String> {
        if bits == 0
            && self.ui.tree.focused() == Some(self.app.panes[0].target.node())
            && let Some(command) = match key {
                "1" => Some("sheet"),
                "2" => Some("curve"),
                "3" => Some("split"),
                _ => None,
            }
        {
            if !repeat {
                self.command(command)?;
            }
            return Ok(true);
        }
        self.ui.tree.set_input_modifiers(input::modifiers(bits));
        self.dispatch(input::keyboard(key, code, bits, true, repeat))
    }
    pub fn key_up(&mut self, key: &str, code: &str, bits: u8) -> Result<bool, String> {
        self.dispatch(input::keyboard(key, code, bits, false, false))
    }
    pub fn window_focus(&mut self, focused: bool) -> Result<(), String> {
        self.dispatch(InputEvent::WindowFocus(focused))?;
        if focused && self.ui.tree.focused().is_none() {
            let _ = self.ui.tree.set_focus_for_seat(
                self.ui.root,
                SeatId::PRIMARY,
                self.app.panes[0].target.node(),
            );
        }
        Ok(())
    }

    /// Milliseconds until the next wake. A parked canvas has no deadline.
    pub fn tick(&mut self, now_ms: f64) -> Result<Option<f64>, String> {
        self.epoch += 1;
        let ui = &mut self.ui;
        let raw_now = if now_ms.is_finite() && now_ms >= 0.0 {
            (now_ms * 1e6) as u64
        } else {
            self.last_raf_ns
                .unwrap_or_else(|| ui.tree.frame_monotonic_ns())
        };
        let raf_now = self.last_raf_ns.map_or(raw_now, |prev| prev.max(raw_now));
        // Only UI animation steps are capped. Keep the transport in f64 so a slow
        // presentation still advances by the entire interval between RAF samples.
        let elapsed = self
            .last_raf_ns
            .map_or(0., |prev| (raf_now - prev) as f64 / 1e9);
        let dt = elapsed.min(0.05) as f32;
        self.last_raf_ns = Some(raf_now);
        let now = raf_now.max(ui.tree.frame_monotonic_ns());
        let input = SurfaceFrameInput::new(ui.root, self.size.viewport(), self.size.scale, dt)
            .with_clock(FrameClockSample {
                frame_epoch: self.epoch,
                dt_seconds: dt,
                monotonic_ns: now,
            });
        let pane = &mut self.app.panes[0];
        if pane.renderer.gpu.scale_factor != self.size.scale {
            pane.renderer.gpu.scale_factor = self.size.scale;
            pane.dirty = true;
        }
        // UI time remains monotonic even when a seek or playback toggle starts
        // a new transport sample. Equal-position seeks also reset this baseline.
        let sample = (
            self.app.session.playhead_seek_revision(),
            self.app.session.transport_revisions().state,
        );
        let continuous = self.transport_sample.replace(sample) == Some(sample);
        if (continuous || !self.app.session.is_playing())
            && self.app.session.needs_tick()
            && elapsed > 0.
        {
            let outcome = self
                .app
                .session
                .advance_frame_into(elapsed, &mut self.app.intervals)
                .map_err(|e| e.to_string())?;
            if outcome.needs_redraw {
                self.app.refresh(0).map_err(|e| e.to_string())?;
            }
        }
        ui.tree.admit_anim_frame_requests(ui.root);
        let mut rt = ui.runtime();
        rt.set_frame_metrics(input);
        rt.advance(Duration::from_secs_f32(dt));
        self.app.flush(&mut rt).map_err(|e| e.to_string())?;
        let result = rt
            .finish_with_layout_feedback(
                input,
                &mut self.app,
                |_, input, tree, text| input.layout(tree, text),
                |app, rt| app.flush(rt),
                |app, _| Ok(Some(app)),
            )
            .map_err(|e: Box<dyn std::error::Error>| e.to_string())?;
        ui.tree.drain_cues().for_each(drop);
        if result.repainted() {
            self.painted += 1;
            self.damage = ui.paint.damage_region();
        }
        if self.app.session.repaint_hint().needs_tick() {
            return Ok(Some(0.));
        }
        Ok(match result.wake() {
            WakeDemand::Parked => None,
            WakeDemand::ContinuousFrame => Some(0.),
            WakeDemand::OneShotDeadline { deadline_ns } => {
                Some(deadline_ns.saturating_sub(now) as f64 / 1e6)
            }
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub fn telemetry(&self) -> Result<JsValue, JsError> {
        serde_wasm_bindgen::to_value(&self.snapshot()).map_err(crate::error)
    }
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
