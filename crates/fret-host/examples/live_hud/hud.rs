use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::{Duration, Instant};

use fret_base::BaseRuntime;
use fret_core::input::KeyCode;
use fret_core::layout::{Length, ViewportMetrics};
use fret_core::paint::{PaintCache, PaintOverlay, PaintOverlayContext};
use fret_core::text::{Blob, GenericFamily, TextLayoutCache};
use fret_core::{
    ActiveInputDevice, ClipboardIntent, ClipboardRequest, FrameClockSample, InputEvent,
    InputResponse, NavDirection, NodeId, ThemedBackground, UiAction, UiTree, WakeDemand,
};
use fret_data::asset::{AssetBytes, AssetProvider, AssetStatus, AssetUri};
use fret_data::atlas::{AtlasPage, AtlasRect, ResourceMap};
use fret_data::blueprint::SourceSpan;
use fret_data::frame::{SurfaceFrame, SurfaceFrameInput};
use fret_data::{DataStore, UiValue};
use fret_data::{
    patch::{MountOptions, ReloadDecision},
    runtime::MountedBundle,
};
use fret_devtools::{
    BatchTrace, DevTools, DevToolsAction, FrameTiming, RendererStatsSnapshot, StageTiming,
    TimingStage,
};
use fret_host::driver_core::{SurfaceClock, sequential_frame_clock};
use fret_host::session::{ClipboardError, ClipboardService, NativeKey};
use fret_host::{HostSessionDriver, devtools_skin};
use fret_loader::blake3_64;
use fret_render::{
    BgImageRomTemplate, Color, DrawList, MaterialId, NineSliceInsets, PaintInkRef, PaintTemplateId,
    Rect, UiSurface, UvRect,
};

use super::{
    Result,
    sources::{ATLAS_IMAGE, HudBlueprint},
};

pub(super) const BLUEPRINT: &str = "hud.fret";
pub(super) const THEME: &str = "hud_theme.fret";
pub(super) const SHADER: &str = "hud_glow.wgsl";
pub(super) const RESOURCE_DIR: &str = "hud_assets/";
pub(super) const ATLAS: &str = "hud_assets/hud_atlas.json";
pub(super) const FONT_FILES: [&str; 2] = ["hud_assets/hud.ttf", "hud_assets/hud.otf"];
const COOLDOWN: Duration = Duration::from_secs(3);
const COOLDOWN_SAMPLE_INTERVAL: Duration = Duration::from_millis(32);
const CUE_CAPACITY: usize = 32;
// Host-projected paint lives above the verified bundle's bounded ROM indices.
const PANEL_IMAGE: PaintTemplateId = PaintTemplateId(u32::MAX);
const PANEL_TINT: PaintInkRef = PaintInkRef(0x3fff_ffff);
const PANEL_TEXTURE: NonZeroU32 = NonZeroU32::MIN;
const AMBER_THEME: &str = "hud.amber_theme";
const CLIPBOARD_TEXT_LIMIT: usize = 1024 * 1024;

pub(super) trait TextClipboard {
    fn read_text(&mut self) -> std::result::Result<String, ClipboardError>;
    fn write_text(&mut self, text: &str) -> std::result::Result<(), ClipboardError>;
}

impl TextClipboard for ClipboardService {
    fn read_text(&mut self) -> std::result::Result<String, ClipboardError> {
        self.get_text_limited(CLIPBOARD_TEXT_LIMIT)
    }

    fn write_text(&mut self, text: &str) -> std::result::Result<(), ClipboardError> {
        self.set_text(text)
    }
}

#[derive(Clone, Copy)]
pub(super) struct PanelSprite {
    pub texture: NonZeroU32,
    pub frame: AtlasRect,
    uv: UvRect,
    nine_slice: Option<NineSliceInsets>,
}

#[derive(Clone, Copy)]
pub(super) enum Pad {
    Move(NavDirection),
    Confirm,
}

pub(super) struct Hud {
    pub tree: UiTree,
    pub store: DataStore,
    pub text: TextLayoutCache,
    paint_cache: PaintCache,
    pub list: DrawList,
    mounted: MountedBundle,
    panel: Option<NodeId>,
    panel_texture: NonZeroU32,
    cooldown: Option<NodeId>,
    material: MaterialId,
    glow: Option<[f32; 3]>,
    fired_at: Option<Instant>,
    clock: Option<SurfaceClock>,
    last_frame: Option<Instant>,
    last_real_motion_ns: u64,
    sim_caught_up: Duration,
    controls: BaseRuntime,
    tools: DevTools,
    tools_appearance: devtools_skin::Appearance,
    batches: Vec<BatchTrace>,
    batches_changed: bool,
}

impl Hud {
    pub fn new(
        blueprint: HudBlueprint,
        text: TextLayoutCache,
        material: MaterialId,
        sprite: PanelSprite,
    ) -> Result<Self> {
        let mut tree = UiTree::new();
        tree.set_cue_capacity(CUE_CAPACITY);
        let mut store = DataStore::new();
        set(&mut store, AMBER_THEME, false.into());
        write_sprite(&mut store, sprite);
        set(&mut store, "hud.status", UiValue::Str("Ready".into()));
        let mut controls = BaseRuntime::default();
        // HUD controls are native nodes. The host supplies the cooldown paint at extraction.
        let module = blueprint.source.compile(&[])?;
        let options = MountOptions {
            track_changes: true,
            ..Default::default()
        };
        let mut mounted = module.mount(&mut tree, &mut store, "PlayerHud", options)?;
        controls.attach(&mut tree, &mut store, &mounted)?;
        controls.flush(&mut tree, &mut store, &mut mounted)?;
        let mut hud = Self {
            tree,
            store,
            text,
            paint_cache: PaintCache::new(),
            list: DrawList::with_capacity(64, 256),
            mounted,
            panel: None,
            panel_texture: sprite.texture,
            cooldown: None,
            material,
            glow: None,
            fired_at: None,
            clock: None,
            last_frame: None,
            last_real_motion_ns: 0,
            sim_caught_up: Duration::ZERO,
            controls,
            tools: DevTools::default(),
            tools_appearance: devtools_skin::Appearance::default(),
            batches: Vec::new(),
            batches_changed: false,
        };
        hud.resolve_paint_nodes(blueprint.cooldown_material);
        Ok(hud)
    }

    pub fn node(&self, key: &str) -> Option<NodeId> {
        self.tree.find_by_key(self.mounted.root(), key)
    }

    pub fn patch(&mut self, blueprint: HudBlueprint, now: Instant) -> Result<()> {
        self.catch_up_motion(now);
        self.controls.reload(
            &mut self.tree,
            &mut self.store,
            &mut self.mounted,
            blueprint.source,
        )?;
        self.resolve_paint_nodes(blueprint.cooldown_material);
        Ok(())
    }

    pub(super) fn preserved_event_route(&self, node: NodeId) -> bool {
        self.mounted.reload_impact().is_some_and(|impact| {
            impact.survivors.iter().any(|survivor| {
                survivor.previous == node
                    && survivor.current == Some(node)
                    && survivor.resources.event_route == ReloadDecision::Preserve
            })
        })
    }

    fn resolve_paint_nodes(&mut self, material: Option<SourceSpan>) {
        self.panel = self.node("panel");
        self.cooldown = material.and_then(|site| {
            let node = self.node("cooldown")?;
            let span = self.mounted.source_span(node)?;
            (span.file_id == site.file_id
                && span.start >= site.start
                && span.start < site.start + site.len)
                .then_some(node)
        });
    }

    pub fn set_sprite(&mut self, sprite: PanelSprite) {
        write_sprite(&mut self.store, sprite);
        self.panel_texture = sprite.texture;
    }

    fn update_panel_background(&mut self) {
        let Some(panel) = self.panel else {
            return;
        };
        // The bundle evaluates the authored image record. The host resolves its
        // atlas-backed image to the texture registered by the renderer.
        let image = self.mounted.active_prop(&self.store, panel, "bg_image");
        let paint = image
            .as_ref()
            .and_then(UiValue::as_object)
            .and_then(|image| (image.get("src")?.as_u64()? == ATLAS_IMAGE).then_some(image));
        if let Some(image) = paint {
            let slice = image.get("slice").and_then(UiValue::as_object);
            let insets = ["top", "bottom", "start", "end"].map(|name| {
                match slice.and_then(|record| record.get(name)) {
                    Some(UiValue::Length(Length::Px(value))) => *value,
                    _ => 0.0,
                }
            });
            let mode = |name, names: &[&str]| {
                let variant = image.get(name).and_then(UiValue::as_u64);
                names
                    .iter()
                    .position(|name| variant == Some(blake3_64(name.as_bytes())))
                    .unwrap_or(0) as u8
            };
            let tint = match image.get("tint") {
                Some(UiValue::Color(color)) => *color,
                _ => Color::WHITE,
            };
            self.tree.set_themed_paint_ink(None, PANEL_TINT, tint);
            self.tree.set_bg_image_template(
                PANEL_IMAGE,
                BgImageRomTemplate {
                    asset_id: self.panel_texture.get(),
                    tint: PANEL_TINT,
                    fit: mode("fit", &["fill", "contain", "cover", "scale_down"]),
                    repeat: mode("repeat", &["none", "x", "y", "both"]),
                    sampling: mode("sampling", &["linear", "nearest"]),
                    flags: 0,
                    slice_insets: insets,
                },
            );
        }
        self.tree.set_node_themed_background(
            panel,
            ThemedBackground {
                image: paint.map(|_| PANEL_IMAGE),
                gradient: None,
            },
        );
    }

    pub fn set_material(&mut self, material: MaterialId, glow: Option<[f32; 3]>) {
        self.material = material;
        self.glow = glow;
    }

    pub fn set_fonts(&mut self, fonts: TextLayoutCache) {
        self.text = fonts;
        self.tree.invalidate_text_measurements();
    }

    pub fn input(
        &mut self,
        input: Pad,
        device: ActiveInputDevice,
        now: Instant,
    ) -> Result<Option<UiAction>> {
        let event = match input {
            Pad::Move(direction) => InputEvent::Navigate {
                seat: fret_core::SeatId::PRIMARY,
                direction,
                device,
            },
            Pad::Confirm => InputEvent::Confirm {
                seat: fret_core::SeatId::PRIMARY,
                device,
            },
        };
        self.dispatch(event, now).map(|(_, action)| action)
    }

    pub fn can_quit_on_escape(&self) -> bool {
        !self.tools.is_open()
            && self
                .tree
                .focused()
                .is_none_or(|node| self.tree.text_edit(node).is_none())
    }

    pub fn key(
        &mut self,
        key: NativeKey<'_>,
        now: Instant,
        mut clipboard: Option<&mut dyn TextClipboard>,
    ) -> Result<InputResponse> {
        let mut result = Ok(InputResponse::default());
        key.dispatch(|event| {
            result = match &mut clipboard {
                Some(clipboard) => self.dispatch_with_clipboard(event, now, Some(&mut **clipboard)),
                None => self.dispatch(event, now),
            }
            .map(|(response, _)| response);
            result.as_ref().copied().unwrap_or_default()
        });
        result
    }

    pub fn dispatch(
        &mut self,
        event: InputEvent,
        now: Instant,
    ) -> Result<(InputResponse, Option<UiAction>)> {
        self.dispatch_with_clipboard(event, now, None)
    }

    pub fn dispatch_with_clipboard(
        &mut self,
        event: InputEvent,
        now: Instant,
        clipboard: Option<&mut dyn TextClipboard>,
    ) -> Result<(InputResponse, Option<UiAction>)> {
        let event = match event {
            InputEvent::GamepadButton {
                seat,
                button: KeyCode::GamepadEast,
                pressed: true,
                repeat: false,
            } => InputEvent::Cancel {
                seat,
                device: ActiveInputDevice::Gamepad,
            },
            InputEvent::GamepadButton {
                button: KeyCode::GamepadStart,
                pressed: true,
                repeat: false,
                ..
            } => {
                self.toggle_inspector()?;
                return Ok((
                    InputResponse::default().with(|response| response.consumed = true),
                    None,
                ));
            }
            event => event,
        };
        let monotonic_ns = self.sample_motion(now, Duration::ZERO);
        self.controls.sample_timer_time(&self.tree, monotonic_ns);
        let _ = self.tree.resolve_keymap_deadlines();
        let pending = self.drain_actions(now)?;
        let consumed = InputResponse::default().with(|response| response.consumed = true);
        if let InputEvent::KeyDown { stroke, repeat } = &event
            && !stroke.modifiers.ctrl
            && !stroke.modifiers.meta
        {
            match stroke.key {
                KeyCode::Function(12) => {
                    if !repeat {
                        self.toggle_inspector()?;
                    }
                    return Ok((consumed, pending));
                }
                KeyCode::Function(2) => {
                    if !repeat {
                        self.toggle_theme()?;
                    }
                    return Ok((consumed, pending));
                }
                _ => {}
            }
        }
        let root = self.mounted.root();
        if self.tools.pick_input(
            &mut self.tree,
            &mut self.store,
            &mut [&mut self.mounted],
            root,
            &event,
        )? {
            return Ok((consumed, pending));
        }
        let starting_hold = matches!(
            event,
            InputEvent::GamepadNavigationHold {
                direction: Some(_),
                ..
            }
        );
        let origin = self.tree.surface_origin(root);
        let before = self.controls.capture_input(&self.tree, &event);
        let mut settled = Ok(());
        let response = if let Some(response) = self.controls.pre_dispatch(
            &mut self.tree,
            &mut self.store,
            root,
            &event,
            Default::default(),
            before,
        ) {
            response
        } else {
            let mut response = self.controls.dispatch_core_input(
                &mut self.tree,
                &self.store,
                root,
                event.clone().into(),
                Default::default(),
            );
            if let Some(clipboard) = clipboard
                && let Some(request) = response.clipboard.take()
            {
                settled = self.settle_clipboard(request, clipboard);
            }
            self.controls.route_input(
                &mut self.tree,
                &mut self.store,
                root,
                &event,
                before,
                &mut response,
            );
            response
        };
        if starting_hold && !response.suppressed {
            let (controls, store) = (&mut self.controls, &mut self.store);
            self.tree.route_gamepad_navigation_before_motion(
                std::time::Duration::ZERO,
                |tree, root, event| controls.dispatch(tree, store, root, event, Default::default()),
            );
        }
        if let Some(tap) = self.tools.event_tap() {
            tap.record_input(origin, &event, &response);
        }
        let forwarded = self.drain_actions(now)?;
        self.controls
            .flush(&mut self.tree, &mut self.store, &mut self.mounted)?;
        settled?;
        Ok((response, pending.or(forwarded)))
    }

    fn settle_clipboard(
        &mut self,
        request: ClipboardRequest,
        clipboard: &mut dyn TextClipboard,
    ) -> std::result::Result<(), ClipboardError> {
        match request.intent() {
            ClipboardIntent::Copy | ClipboardIntent::Cut => {
                if let Some(text) = self.tree.clipboard_text(request) {
                    if text.len() > CLIPBOARD_TEXT_LIMIT {
                        return Err(ClipboardError::PayloadTooLarge);
                    }
                    clipboard.write_text(text)?;
                    if request.intent() == ClipboardIntent::Cut {
                        let _ = self.tree.confirm_clipboard_cut(request);
                    }
                }
            }
            ClipboardIntent::Paste => match clipboard.read_text() {
                Ok(text) if !text.is_empty() => {
                    let _ = self
                        .controls
                        .apply_clipboard_paste(&mut self.tree, request, &text);
                }
                Ok(_) | Err(ClipboardError::ContentUnavailable) => {}
                Err(error) => return Err(error),
            },
        }
        Ok(())
    }

    fn drain_actions(&mut self, now: Instant) -> Result<Option<UiAction>> {
        let mut forwarded = None;
        while self.store.has_pending_publication(&self.tree) {
            let batch = self
                .store
                .publish_frame(&mut self.tree, [&mut self.mounted])?;
            for request in batch.confirmations {
                self.store.resolve_confirmation(&self.tree, request, false);
            }
            let attempts: Vec<_> = self.tree.drain_dismiss_attempts().collect();
            for attempt in attempts {
                let current = self.tree.is_current_dismiss_attempt(attempt);
                if current && self.controls.manages_dismissal(attempt.root) {
                    self.controls
                        .dismiss_attempt(&mut self.tree, &mut self.store, attempt);
                } else {
                    let _ = self.tree.resolve_dismiss_attempt(attempt, current);
                }
            }
            let origin = self.tree.surface_origin(self.mounted.root());
            let mut tap = self.tools.event_tap();
            for cue in self.tree.drain_cues() {
                if let Some(tap) = tap.as_deref_mut() {
                    tap.record_cue(origin, &cue);
                }
            }
            for action in batch.actions.into_iter().map(|item| item.action) {
                if let Some(tap) = self.tools.event_tap() {
                    tap.record_action(&self.store, &action);
                    match self.tools.handle_action(
                        &mut self.tree,
                        &mut self.store,
                        &mut [&mut self.mounted],
                        &action,
                    )? {
                        DevToolsAction::Closed => {
                            self.batches.clear();
                            continue;
                        }
                        DevToolsAction::Handled => continue,
                        _ => {}
                    }
                }
                if let UiAction::Trigger { action, .. } = &action
                    && let Some(status) = match self.store.action_interner().resolve(*action) {
                        Some("hud.shield") => Some("Shield deployed"),
                        Some("hud.pulse") => Some("Pulse emitted"),
                        Some("hud.repair") => Some("Repair engaged"),
                        Some("hud.scan") => Some("Scan started"),
                        _ => None,
                    }
                {
                    set(&mut self.store, "hud.status", UiValue::Str(status.into()));
                    self.fired_at = Some(now);
                }
                forwarded.get_or_insert(action);
            }
        }
        Ok(forwarded)
    }

    fn toggle_theme(&mut self) -> Result<()> {
        let path = self.store.path(AMBER_THEME);
        let enabled = self.store.get(path).and_then(UiValue::as_bool) == Some(true);
        let _ = self.store.set(path, (!enabled).into());
        self.controls
            .flush(&mut self.tree, &mut self.store, &mut self.mounted)?;
        Ok(())
    }

    fn toggle_inspector(&mut self) -> Result<()> {
        if self.tools.is_open() {
            self.tools
                .close(&mut self.tree, &mut self.store, &mut [&mut self.mounted])?;
            self.batches.clear();
        } else {
            let root = self.mounted.root();
            self.tools_appearance.open(
                &mut self.tools,
                &mut self.tree,
                &mut self.store,
                root,
                root,
            )?;
        }
        Ok(())
    }

    pub fn inspector(&self) -> Option<&DevTools> {
        self.tools.is_open().then_some(&self.tools)
    }

    pub fn set_renderer_stats(&mut self, stats: RendererStatsSnapshot) {
        self.tools.set_renderer_stats(stats);
    }

    pub fn set_batch_trace(&mut self, trace: impl Iterator<Item = fret_wgpu::BatchBreak>) {
        let batches: Vec<_> = trace
            .take(512)
            .map(|batch| BatchTrace {
                rect: batch.bounds,
                instance_start: batch.instance_start,
                reason: batch.reason,
            })
            .collect();
        self.batches_changed = batches != self.batches;
        if self.batches_changed {
            self.tools.record_batches(batches.iter().copied());
            self.batches = batches;
        }
    }

    pub fn wake_demand(&self) -> WakeDemand {
        if self.batches_changed || self.store.has_pending_publication(&self.tree) {
            return WakeDemand::ContinuousFrame;
        }
        // Relative producers such as the caret measure from the last tick.
        let monotonic_ns = self.tree.frame_monotonic_ns();
        let demand = HostSessionDriver::wake_demand(
            &self.tree,
            &self.controls,
            self.mounted.root(),
            monotonic_ns,
        )
        .demand;
        if let (Some(start), Some(clock)) = (self.fired_at, &self.clock) {
            let end = start + COOLDOWN;
            // The visible ring samples progress at a bounded cadence. A cooldown
            // without painted progress needs only its completion frame.
            let due = if self.material.0 != 0
                && self.cooldown.is_some_and(|node| self.tree.is_painted(node))
            {
                (self.last_frame.unwrap_or(start) + COOLDOWN_SAMPLE_INTERVAL).min(end)
            } else {
                end
            };
            demand.combine(WakeDemand::OneShotDeadline {
                deadline_ns: clock.nanoseconds(due),
            })
        } else {
            demand
        }
    }

    pub fn wake_instant(&self, deadline_ns: u64) -> Option<Instant> {
        self.clock
            .as_ref()?
            .instant_at(Duration::from_nanos(deadline_ns))
    }

    fn time_ns(&mut self, now: Instant) -> u64 {
        self.clock
            .get_or_insert_with(|| SurfaceClock::new(now))
            .nanoseconds(now)
    }

    fn sample_motion(&mut self, now: Instant, sim_step: Duration) -> u64 {
        let sample = self.time_ns(now);
        self.tree.sample_frame_time(sample);
        let monotonic_ns = self.tree.frame_monotonic_ns();
        let previous_ns = std::mem::replace(&mut self.last_real_motion_ns, monotonic_ns);
        let real_delta = Duration::from_nanos(monotonic_ns.saturating_sub(previous_ns));
        let sim_delta = sim_step.saturating_sub(self.sim_caught_up);
        self.sim_caught_up += sim_delta;
        if !real_delta.is_zero() || !sim_delta.is_zero() {
            let real_dt = real_delta.as_secs_f32();
            // Input deadlines must see idle time before dispatch. The frame tick deducts
            // input time already sampled here.
            self.tree.tick_caret(real_dt);
            let _ = self
                .tree
                .catch_up_animations(real_dt, sim_delta.as_secs_f32());
        }
        monotonic_ns
    }

    fn catch_up_motion(&mut self, now: Instant) -> (u64, Duration) {
        let mut last_frame = self.last_frame;
        let sim_step = sequential_frame_clock(&mut last_frame, now).sim_delta;
        (self.sample_motion(now, sim_step), sim_step)
    }

    pub fn extract(&mut self, surface: UiSurface, now: Instant) -> Result<()> {
        self.tree.admit_anim_frame_requests(self.mounted.root());
        let (monotonic_ns, sim_step) = self.catch_up_motion(now);
        self.last_frame = Some(now);
        self.sim_caught_up = Duration::ZERO;
        let sample = FrameClockSample {
            monotonic_ns,
            dt_seconds: sim_step.as_secs_f32(),
            frame_epoch: self.controls.frame_counter().saturating_add(1),
        };
        self.controls
            .advance_for_frame(&mut self.tree, &mut self.store, sample);
        let _ = self.tree.resolve_keymap_deadlines();
        let _ = self.drain_actions(now)?;
        let progress = if let Some(start) = self.fired_at {
            let elapsed = now.saturating_duration_since(start);
            if elapsed >= COOLDOWN {
                self.fired_at = None;
                set(&mut self.store, "hud.status", UiValue::Str("Ready".into()));
                1.0
            } else {
                elapsed.as_secs_f32() / COOLDOWN.as_secs_f32()
            }
        } else {
            1.0
        };
        self.controls
            .flush(&mut self.tree, &mut self.store, &mut self.mounted)?;
        self.update_panel_background();
        let mut cooldown = CooldownPaint {
            node: self.cooldown,
            material: self.material,
            progress,
            glow: self.glow,
        };
        self.batches_changed = false;
        let root = self.mounted.root();
        // Deltas were sampled before publication. Finish settles this epoch with zero
        // additional motion time and advances store choreography before painting.
        let mut input = SurfaceFrameInput::new(
            root,
            ViewportMetrics::new(surface.logical_size().into()),
            surface.scale_factor(),
            0.0,
        )
        .for_surface(surface)
        .with_frame_epoch(sample.frame_epoch);
        input.force_extract = true;
        let marks = if self.tools.is_open() {
            let layout_start = Instant::now();
            input.layout(&mut self.tree, &mut self.text);
            self.tools_appearance.refresh(
                &mut self.tools,
                &mut self.tree,
                &mut self.store,
                root,
                &mut [&mut self.mounted],
            )?;
            if let Some(tap) = self.tools.perf_tap() {
                let frame = tap
                    .frames()
                    .next_back()
                    .map_or(0, |sample| sample.frame + 1);
                tap.record(FrameTiming {
                    frame,
                    stages: [(
                        TimingStage::Layout,
                        StageTiming {
                            cpu: Some(layout_start.elapsed()),
                            gpu: None,
                        },
                    )]
                    .into(),
                });
            }
            self.tools
                .sync(&mut self.tree, &mut self.store, &mut [&mut self.mounted])?;
            if !self.tools.wants_batch_trace() {
                self.batches.clear();
            }
            self.tools.overlay_descriptors(&self.tree, &self.store)
        } else {
            Vec::new()
        };
        let mut overlay = devtools_skin::DiagnosticOverlay::new(root, &marks, Some(&mut cooldown));
        SurfaceFrame {
            tree: &mut self.tree,
            store: &mut self.store,
            text: &mut self.text,
            paint_cache: &mut self.paint_cache,
            draw_list: &mut self.list,
        }
        .finish(input, |layout, tree, text| {
            layout.layout(tree, text);
            Some(&mut overlay)
        });
        Ok(())
    }

    pub fn ime_query(&mut self) -> Option<fret_core::ImeQuery> {
        self.tree.ime_query(self.mounted.root(), &mut self.text)
    }

    pub fn mounted_value(&self, node: NodeId, name: &str) -> Option<&UiValue> {
        self.mounted
            .get_local(&self.store, self.mounted.instance(node)?, name)
    }
}

struct CooldownPaint {
    node: Option<NodeId>,
    material: MaterialId,
    progress: f32,
    glow: Option<[f32; 3]>,
}

impl PaintOverlay for CooldownPaint {
    fn bounds(&self, node: NodeId, bounds: Rect) -> Option<Rect> {
        (self.node == Some(node) && self.material.0 != 0).then_some(bounds)
    }

    fn paint(&mut self, _: &UiTree, context: PaintOverlayContext, out: &mut DrawList) {
        let bytes = if let Some([r, g, b]) = self.glow {
            [self.progress, r, g, b, 1.0]
        } else {
            [self.progress, 0.0, 0.0, 0.0, 0.0]
        }
        .map(f32::to_ne_bytes);
        let len = if self.glow.is_some() { 20 } else { 4 };
        out.push_material(
            context.bounds,
            self.material,
            &bytes.as_flattened()[..len],
            context.opacity,
            4,
        );
    }
}

fn set(store: &mut DataStore, name: &str, value: UiValue) {
    let id = store.path(name);
    let _ = store.set(id, value);
}

fn write_sprite(store: &mut DataStore, sprite: PanelSprite) {
    set(store, "hud.atlas", ATLAS_IMAGE.into());
    let uv = sprite.uv;
    let insets = sprite.nine_slice.unwrap_or_default();
    set(
        store,
        "hud.panel_uv",
        UiValue::List([uv.u0, uv.v0, uv.u1, uv.v1].map(UiValue::from).into()),
    );
    set(
        store,
        "hud.panel_insets",
        UiValue::List(
            insets
                .to_array()
                .map(|px| UiValue::Length(Length::Px(px)))
                .into(),
        ),
    );
}

#[cfg(test)]
#[test]
fn panel_insets_keep_left_right_top_bottom_order() {
    let mut store = DataStore::new();
    write_sprite(
        &mut store,
        PanelSprite {
            texture: PANEL_TEXTURE,
            frame: AtlasRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            uv: UvRect::FULL,
            nine_slice: Some(NineSliceInsets {
                left: 1.0,
                right: 2.0,
                top: 3.0,
                bottom: 4.0,
                inset_scale: 1.0,
            }),
        },
    );
    let path = store.find_path("hud.panel_insets").unwrap();
    assert_eq!(
        store.get(path).and_then(UiValue::as_list),
        Some(
            [1.0, 2.0, 3.0, 4.0]
                .map(|px| UiValue::Length(Length::Px(px)))
                .as_slice()
        )
    );
}

#[cfg(test)]
const APPEAR_HUD: &str = r#"
        @fret(1)

        action hud_repair() = "hud.repair"
        action hud_scan() = "hud.scan"

        keyframes appear {
            from {
                opacity: 0
            }
            50% {
                emit hud_scan()
            }
            to {
                opacity: 1
            }
        }

        export component PlayerHud() {
            state finished: Bool = false

            frame &panel(key: "panel", w: 80dp, h: 40dp)
                @animation(track: "appear", frames: appear, duration: 120ms, curve: .linear) {
                on animation_end => {
                    set finished = true
                    emit hud_repair()
                }
            }
        }
        "#;

#[cfg(test)]
const STILL_HUD: &str = r#"@fret(1)
export component PlayerHud() { frame &panel(key: "panel", w: 80dp, h: 40dp) }
"#;

#[cfg(test)]
const TEST_SURFACE: UiSurface = UiSurface::Offscreen {
    width: 160.0,
    height: 90.0,
    scale_factor: 1.0,
};

#[cfg(test)]
fn test_blueprint(source: &str) -> Result<HudBlueprint> {
    Ok(HudBlueprint {
        source: fret_data::parse_blueprint(source)?,
        cooldown_material: None,
    })
}

#[cfg(test)]
fn test_hud(source: &str) -> Result<Hud> {
    test_hud_with_blueprint(test_blueprint(source)?)
}

#[cfg(test)]
fn test_hud_with_blueprint(blueprint: HudBlueprint) -> Result<Hud> {
    Hud::new(
        blueprint,
        TextLayoutCache::new(),
        MaterialId(1),
        PanelSprite {
            texture: PANEL_TEXTURE,
            frame: AtlasRect {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            },
            uv: UvRect::FULL,
            nine_slice: None,
        },
    )
}

#[cfg(test)]
#[test]
fn authored_hud_motion_advances_and_returns_to_idle() -> Result<()> {
    let surface = TEST_SURFACE;
    let mut hud = test_hud(APPEAR_HUD)?;
    let panel = hud.node("panel").ok_or("missing HUD panel")?;
    let now = Instant::now();
    hud.extract(surface, now)?;
    let status = hud.store.find_path("hud.status").unwrap();
    assert_eq!(hud.tree.style(panel).unwrap().opacity, 0.0);
    assert_eq!(hud.mounted_value(panel, "finished"), Some(&false.into()));
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    hud.extract(surface, now + Duration::from_millis(60))?;
    assert!((hud.tree.style(panel).unwrap().opacity - 0.5).abs() < 1e-6);
    assert_eq!(
        hud.store.get(status).and_then(UiValue::as_str),
        Some("Scan started")
    );
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    let end = now + Duration::from_millis(120);
    hud.extract(surface, end)?;
    assert_eq!(hud.tree.style(panel).unwrap().opacity, 1.0);
    assert_eq!(hud.mounted_value(panel, "finished"), Some(&true.into()));
    assert_eq!(
        hud.store.get(status).and_then(UiValue::as_str),
        Some("Repair engaged")
    );
    assert!(!hud.tree.has_active_animations());
    assert!(!hud.tree.has_input_output());
    let due = end + COOLDOWN;
    let deadline_ns = (Duration::from_millis(120) + COOLDOWN).as_nanos() as u64;
    let wake = WakeDemand::OneShotDeadline { deadline_ns };
    assert_eq!(hud.wake_demand(), wake);
    assert_eq!(hud.wake_instant(deadline_ns), Some(due));
    assert!(!HostSessionDriver::should_present(wake, deadline_ns - 1));
    assert!(HostSessionDriver::should_present(wake, deadline_ns));
    hud.cooldown = Some(panel);
    assert_eq!(
        hud.wake_demand()
            .deadline_ns()
            .and_then(|ns| hud.wake_instant(ns)),
        Some(end + COOLDOWN_SAMPLE_INTERVAL),
    );
    hud.batches_changed = true;
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    hud.extract(surface, due)?;
    assert_eq!(
        hud.store.get(status).and_then(UiValue::as_str),
        Some("Ready")
    );
    assert_eq!(hud.wake_demand(), WakeDemand::Parked);
    Ok(())
}

#[cfg(test)]
#[test]
fn reload_after_idle_starts_new_motion_at_the_patch_sample() -> Result<()> {
    let mut hud = test_hud(STILL_HUD)?;
    let now = Instant::now();
    hud.extract(TEST_SURFACE, now)?;
    let panel = hud.node("panel").unwrap();
    assert_eq!(hud.wake_demand(), WakeDemand::Parked);
    let patch_time = now + Duration::from_secs(4);
    hud.patch(test_blueprint(APPEAR_HUD)?, patch_time)?;
    assert_eq!(hud.node("panel"), Some(panel));
    assert_eq!(hud.controls.frame_counter(), 1);

    hud.extract(TEST_SURFACE, patch_time)?;
    assert_eq!(hud.tree.style(panel).unwrap().opacity, 0.0);
    assert!(hud.tree.animation_running(panel));
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    hud.extract(TEST_SURFACE, patch_time + Duration::from_millis(60))?;
    assert!((hud.tree.style(panel).unwrap().opacity - 0.5).abs() < 1e-6);
    hud.extract(TEST_SURFACE, patch_time + Duration::from_millis(120))?;
    assert_eq!(hud.tree.style(panel).unwrap().opacity, 1.0);
    assert_eq!(hud.mounted_value(panel, "finished"), Some(&true.into()));
    assert!(!hud.tree.animation_running(panel));
    Ok(())
}

#[cfg(test)]
#[test]
fn input_sampling_preserves_sim_steps_frame_count_and_marker_delivery() -> Result<()> {
    use fret_core::{
        ClockDomain, CueId, CueTrigger, HapticKind, PointerId,
        behaviors::{Animation, AnimationMarker, MarkerEvent},
        input::{CueSpec, PointerPhase},
    };
    use fret_devtools::{EventFilter, EventTrace};

    fn markers(hud: &mut Hud) -> Vec<EventTrace> {
        hud.tools
            .event_tap()
            .unwrap()
            .records(EventFilter::Cue)
            .filter_map(|record| {
                matches!(
                    record.trace,
                    EventTrace::Cue {
                        trigger: CueTrigger::AnimationMarker,
                        ..
                    }
                )
                .then_some(record.trace)
            })
            .collect()
    }

    let now = Instant::now();
    let render = |input_times: &[u64]| -> Result<_> {
        let mut hud = test_hud(STILL_HUD)?;
        hud.toggle_inspector()?;
        hud.extract(TEST_SURFACE, now)?;
        let panel = hud.node("panel").unwrap();
        hud.tree.set_motion_clock_domain(panel, ClockDomain::Sim);
        hud.tree.set_animation(
            panel,
            Some(Animation {
                duration: 0.12,
                markers: vec![AnimationMarker {
                    offset: 0.5,
                    event: MarkerEvent::Cue(CueSpec {
                        cue: CueId("test/timeline".into()),
                        haptic: HapticKind::None,
                        param: None,
                    }),
                }],
                ..Default::default()
            }),
        );
        for &ms in input_times {
            let event = PointerPhase::Move([1.0, 0.0]).at(PointerId::Mouse, [ms as f32, 20.0]);
            hud.dispatch(event, now + Duration::from_millis(ms))?;
            assert_eq!(hud.tree.frame_monotonic_ns(), ms * 1_000_000);
            assert_eq!(hud.controls.frame_counter(), 1);
            assert_eq!(hud.tree.motion_time_in(ClockDomain::Sim), Duration::ZERO);
            assert!(markers(&mut hud).is_empty());
        }
        hud.extract(TEST_SURFACE, now + Duration::from_millis(250))?;
        let sim_time = hud.tree.motion_time_in(ClockDomain::Sim);
        assert_eq!(sim_time.as_secs_f32(), 0.1);
        let frame = hud.controls.frame_counter();
        assert_eq!(frame, 2);
        let cues = markers(&mut hud);
        assert!(matches!(cues.as_slice(), [EventTrace::Cue { source, .. }] if *source == panel));
        hud.extract(TEST_SURFACE, now + Duration::from_millis(300))?;
        assert_eq!(markers(&mut hud), cues);
        Ok((sim_time, frame, cues.len()))
    };
    assert_eq!(render(&[])?, render(&[30, 100, 190])?);
    Ok(())
}

#[cfg(test)]
#[test]
fn expired_chord_settles_before_the_next_key_without_advancing_a_frame() -> Result<()> {
    use fret_core::{ClockDomain, CommandDescriptor, KeyBinding, KeyChord, KeyStroke};

    let mut hud = test_hud(STILL_HUD)?;
    let root = hud.mounted.root();
    let fallback = hud.store.action_interner_mut().intern("test.prefix");
    let complete = hud.store.action_interner_mut().intern("test.chord");
    for (action, label) in [(fallback, "Prefix"), (complete, "Complete chord")] {
        hud.tree
            .commands_mut()
            .register(CommandDescriptor::new(action, label));
    }
    let stroke = |key: &str| KeyStroke::logical(KeyCode::Character(key.into()), Default::default());
    assert!(hud.tree.install_keymap(
        root,
        vec![
            KeyBinding::new(KeyChord::single(stroke("g")), fallback),
            KeyBinding::new(
                KeyChord::new([stroke("g").into(), stroke("h").into()]).unwrap(),
                complete
            ),
        ]
    ));
    let key = |key| InputEvent::KeyDown {
        stroke: stroke(key),
        repeat: false,
    };
    let now = Instant::now();
    hud.extract(TEST_SURFACE, now)?;
    let (reply, action) = hud.dispatch(key("g"), now)?;
    assert!(reply.consumed);
    assert!(action.is_none());
    let deadline = hud
        .tree
        .key_chord_deadline()
        .expect("pending two-key chord");

    let (_, action) = hud.dispatch(key("h"), now + deadline + Duration::from_millis(1))?;
    assert!(matches!(action, Some(UiAction::Trigger { action, .. }) if action == fallback));
    assert!(hud.tree.pending_key_chord().is_none());
    assert!(hud.tree.pending_actions().is_empty());
    assert_eq!(hud.controls.frame_counter(), 1);
    assert_eq!(hud.tree.motion_time_in(ClockDomain::Sim), Duration::ZERO);
    Ok(())
}

#[cfg(test)]
#[test]
fn parked_hud_uses_elapsed_time_for_double_clicks() -> Result<()> {
    use fret_core::{ClockDomain, PointerButton, PointerId, input::PointerPhase};

    let source = r#"@fret(1)
export component PlayerHud() {
    state doubled: Bool = false
    button &panel(key: "panel", w: 80dp, h: 40dp) {
        on double_click => set doubled = true
    }
}
"#;
    for (gap, doubled) in [(250, true), (750, false)] {
        let mut hud = test_hud(source)?;
        let now = Instant::now();
        hud.extract(TEST_SURFACE, now)?;
        let panel = hud.node("panel").unwrap();
        let bounds = hud.tree.visual_bounds(panel).unwrap();
        let point = [
            bounds.x + bounds.width / 2.0,
            bounds.y + bounds.height / 2.0,
        ];
        let click = |hud: &mut Hud, at| -> Result<()> {
            let button = PointerButton::Primary;
            for phase in [PointerPhase::Down(button), PointerPhase::Up(button)] {
                let (reply, _) = hud.dispatch(phase.at(PointerId::Mouse, point), at)?;
                assert_eq!(reply.target, Some(panel), "{phase:?}: {reply:?}");
            }
            Ok(())
        };

        click(&mut hud, now)?;
        assert_eq!(hud.mounted_value(panel, "doubled"), Some(&false.into()));
        hud.extract(TEST_SURFACE, now)?;
        assert_eq!(hud.wake_demand(), WakeDemand::Parked);
        let frame = hud.controls.frame_counter();

        let gap = Duration::from_millis(gap);
        click(&mut hud, now + gap)?;
        assert_eq!(
            hud.mounted_value(panel, "doubled"),
            Some(&doubled.into()),
            "{gap:?}"
        );
        assert_eq!(hud.controls.frame_counter(), frame);
        assert_eq!(hud.tree.motion_time_in(ClockDomain::Sim), Duration::ZERO);
        assert_eq!(hud.tree.input_time(), gap.as_secs_f64());
        hud.extract(TEST_SURFACE, now + gap)?;
        assert_eq!(hud.tree.input_time(), gap.as_secs_f64());
    }
    Ok(())
}

#[cfg(test)]
#[derive(Default)]
struct TestClipboard {
    text: Option<String>,
    reject_write: bool,
    reads: usize,
    writes: usize,
}

#[cfg(test)]
impl TextClipboard for TestClipboard {
    fn read_text(&mut self) -> std::result::Result<String, ClipboardError> {
        use unicode_segmentation::UnicodeSegmentation;

        self.reads += 1;
        let text = self
            .text
            .as_deref()
            .ok_or(ClipboardError::ContentUnavailable)?;
        let end = if text.len() <= CLIPBOARD_TEXT_LIMIT {
            text.len()
        } else {
            text.grapheme_indices(true)
                .map(|(start, grapheme)| start + grapheme.len())
                .take_while(|end| *end <= CLIPBOARD_TEXT_LIMIT)
                .last()
                .unwrap_or(0)
        };
        Ok(text[..end].into())
    }

    fn write_text(&mut self, text: &str) -> std::result::Result<(), ClipboardError> {
        self.writes += 1;
        if self.reject_write {
            return Err(ClipboardError::Unsupported("test clipboard write"));
        }
        if text.len() > CLIPBOARD_TEXT_LIMIT {
            return Err(ClipboardError::PayloadTooLarge);
        }
        self.text = Some(text.into());
        Ok(())
    }
}

#[cfg(test)]
fn clipboard_test_hud(now: Instant) -> Result<Hud> {
    let mut hud = test_hud(
        r#"@fret(1)
export component PlayerHud() {
    state crew_note: String = ""
    state copied_note: String = ""
    text_input &editor(key: "editor", w: 180dp, h: 30dp, value <=> crew_note using .enter)
    text_input &destination(key: "destination", w: 180dp, h: 30dp, value <=> copied_note using .enter)
}
"#,
    )?;
    hud.extract(TEST_SURFACE, now)?;
    Ok(hud)
}

#[cfg(test)]
fn clipboard_shortcut(
    hud: &mut Hud,
    clipboard: &mut TestClipboard,
    letter: &str,
    now: Instant,
) -> Result<InputResponse> {
    hud.key(
        NativeKey {
            key: &winit::keyboard::Key::Character(letter.into()),
            key_without_modifiers: None,
            physical_key: None,
            right_alt: false,
            state: winit::event::ElementState::Pressed,
            repeat: false,
            text: Some(letter),
            modifiers: hud.tree.shortcut_platform().primary_modifiers(),
            is_synthetic: false,
        },
        now,
        Some(clipboard),
    )
}

#[cfg(test)]
#[test]
fn clipboard_shortcuts_round_trip_unicode_and_preserve_selection_when_unavailable() -> Result<()> {
    use winit::{
        event::ElementState,
        keyboard::{Key, NamedKey},
    };

    let now = Instant::now();
    let mut hud = clipboard_test_hud(now)?;
    let root = hud.mounted.root();
    let editor = hud.node("editor").unwrap();
    assert!(hud.tree.set_focus_in(root, editor));
    let mut clipboard = TestClipboard::default();
    let shortcut = |hud: &mut Hud, clipboard: &mut TestClipboard, letter: &str| {
        clipboard_shortcut(hud, clipboard, letter, now)
    };
    let content = |hud: &Hud| hud.tree.text_content(editor).unwrap().as_str().to_owned();
    let sample = "你好 👩🏽‍🚀 café";
    assert!(
        hud.dispatch(InputEvent::TextCommit(sample.into()), now)?
            .0
            .consumed
    );
    assert!(shortcut(&mut hud, &mut clipboard, "a")?.consumed);
    assert_eq!(hud.tree.copy_selection(root), Some(sample));

    assert!(shortcut(&mut hud, &mut clipboard, "v")?.consumed);
    assert_eq!(
        hud.tree.copy_selection(root),
        Some(sample),
        "unavailable clipboard"
    );
    clipboard.text = Some(String::new());
    assert!(shortcut(&mut hud, &mut clipboard, "v")?.consumed);
    assert_eq!(
        hud.tree.copy_selection(root),
        Some(sample),
        "empty clipboard"
    );
    assert!(shortcut(&mut hud, &mut clipboard, "c")?.consumed);
    assert_eq!(clipboard.text.as_deref(), Some(sample));
    assert_eq!(content(&hud), sample);

    clipboard.reject_write = true;
    assert!(shortcut(&mut hud, &mut clipboard, "x").is_err());
    assert_eq!(hud.tree.copy_selection(root), Some(sample));
    assert_eq!(content(&hud), sample);
    clipboard.reject_write = false;
    assert!(shortcut(&mut hud, &mut clipboard, "x")?.consumed);
    assert_eq!(clipboard.text.as_deref(), Some(sample));
    assert!(content(&hud).is_empty());
    assert!(shortcut(&mut hud, &mut clipboard, "v")?.consumed);
    assert_eq!(content(&hud), sample);

    assert_eq!(hud.mounted_value(editor, "crew_note"), Some(&"".into()));
    assert!(
        hud.key(
            NativeKey {
                key: &Key::Named(NamedKey::Enter),
                key_without_modifiers: None,
                physical_key: None,
                right_alt: false,
                state: ElementState::Pressed,
                repeat: false,
                text: None,
                modifiers: Default::default(),
                is_synthetic: false,
            },
            now,
            Some(&mut clipboard),
        )?
        .consumed
    );
    assert_eq!(hud.mounted_value(editor, "crew_note"), Some(&sample.into()));

    let destination = hud.node("destination").ok_or("missing second note")?;
    assert!(hud.tree.set_focus_in(root, destination));
    assert!(shortcut(&mut hud, &mut clipboard, "v")?.consumed);
    assert_eq!(hud.tree.text_content(destination).unwrap().as_str(), sample);
    assert_eq!(content(&hud), sample);
    assert!(hud.tree.set_focus_in(root, editor));

    shortcut(&mut hud, &mut clipboard, "a")?;
    assert!(
        hud.dispatch(
            InputEvent::ImePreedit {
                text: "漢".into(),
                selection_utf16: None,
            },
            now
        )?
        .0
        .consumed
    );
    let marked = hud.ime_query().unwrap().marked_range_utf16;
    assert!(marked.is_some());
    let calls = (clipboard.reads, clipboard.writes);
    for key in ["x", "c", "v"] {
        assert!(shortcut(&mut hud, &mut clipboard, key)?.consumed);
    }
    assert_eq!((clipboard.reads, clipboard.writes), calls);
    assert_eq!(hud.ime_query().unwrap().marked_range_utf16, marked);
    Ok(())
}

#[cfg(test)]
#[test]
fn clipboard_budget_preserves_oversized_selection_and_round_trips_the_limit() -> Result<()> {
    let now = Instant::now();
    let mut hud = clipboard_test_hud(now)?;
    let root = hud.mounted.root();
    let editor = hud.node("editor").ok_or("missing note editor")?;
    assert!(hud.tree.set_focus_in(root, editor));
    let mut clipboard = TestClipboard::default();
    let emoji = "👩🏽‍🚀";
    let suffix = "漢字👩🏽‍🚀";
    let exact = format!(
        "{}{suffix}",
        "a".repeat(CLIPBOARD_TEXT_LIMIT - suffix.len())
    );
    assert_eq!(exact.len(), 1024 * 1024);
    assert!(
        hud.dispatch(InputEvent::TextCommit(exact.as_str().into()), now)?
            .0
            .consumed
    );
    assert!(clipboard_shortcut(&mut hud, &mut clipboard, "a", now)?.consumed);
    assert_eq!(hud.tree.copy_selection(root), Some(exact.as_str()));
    assert!(clipboard_shortcut(&mut hud, &mut clipboard, "x", now)?.consumed);
    assert!(hud.tree.text_content(editor).unwrap().as_str().is_empty());
    assert_eq!(clipboard.text.as_deref(), Some(exact.as_str()));
    assert!(clipboard_shortcut(&mut hud, &mut clipboard, "v", now)?.consumed);
    assert_eq!(hud.tree.text_content(editor).unwrap().as_str(), exact);

    assert!(
        hud.dispatch(InputEvent::TextCommit("b".into()), now)?
            .0
            .consumed
    );
    let oversized = format!("{exact}b");
    assert!(clipboard_shortcut(&mut hud, &mut clipboard, "a", now)?.consumed);
    assert_eq!(hud.tree.copy_selection(root), Some(oversized.as_str()));
    let writes = clipboard.writes;
    for letter in ["c", "x"] {
        let error = clipboard_shortcut(&mut hud, &mut clipboard, letter, now).unwrap_err();
        assert!(matches!(
            error.downcast_ref::<ClipboardError>(),
            Some(ClipboardError::PayloadTooLarge)
        ));
        assert_eq!(clipboard.writes, writes);
        assert_eq!(clipboard.text.as_deref(), Some(exact.as_str()));
        assert_eq!(hud.tree.copy_selection(root), Some(oversized.as_str()));
        assert_eq!(hud.tree.text_content(editor).unwrap().as_str(), oversized);
    }

    // A foreign clipboard item can exceed the limit in the middle of a grapheme.
    let prefix = format!("{}漢字", "a".repeat(CLIPBOARD_TEXT_LIMIT - "漢字👩".len()));
    clipboard.text = Some(format!("{prefix}{emoji}"));
    assert!(clipboard_shortcut(&mut hud, &mut clipboard, "v", now)?.consumed);
    assert_eq!(hud.tree.text_content(editor).unwrap().as_str(), prefix);
    Ok(())
}

#[cfg(test)]
#[test]
fn parked_hud_expires_ime_enter_handoff_before_dispatch() -> Result<()> {
    use fret_core::{ClockDomain, KeyStroke};

    let source = r#"@fret(1)
action submit_text() = "test.submit"
export component PlayerHud() {
    text_input &editor(key: "editor", w: 120dp, h: 30dp) {
        on submit => emit submit_text()
    }
}
"#;
    for (gap, ime_owned) in [(60, true), (250, false)] {
        let mut hud = test_hud(source)?;
        hud.tree.set_reduced_motion(true);
        let now = Instant::now();
        hud.extract(TEST_SURFACE, now)?;
        let editor = hud.node("editor").unwrap();
        assert!(hud.tree.set_focus_in(hud.mounted.root(), editor));
        let preedit = |text: &str| InputEvent::ImePreedit {
            text: text.into(),
            selection_utf16: None,
        };
        assert!(hud.dispatch(preedit("字"), now)?.0.consumed);
        assert!(hud.dispatch(preedit(""), now)?.0.consumed);
        assert!(
            hud.dispatch(InputEvent::TextCommit("字".into()), now)?
                .0
                .consumed
        );
        hud.extract(TEST_SURFACE, now)?;
        assert_eq!(hud.wake_demand(), WakeDemand::Parked);
        let frame = hud.controls.frame_counter();

        let (reply, action) = hud.dispatch(
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
                repeat: false,
            },
            now + Duration::from_millis(gap),
        )?;
        assert!(reply.consumed);
        assert_eq!(reply.ime_owned, ime_owned, "{gap} ms: {reply:?}");
        if ime_owned {
            assert!(action.is_none());
        } else {
            assert!(matches!(action, Some(UiAction::Trigger { action, .. })
                if hud.store.action_interner().resolve(action) == Some("test.submit")));
        }
        assert_eq!(hud.controls.frame_counter(), frame);
        assert_eq!(hud.tree.motion_time_in(ClockDomain::Sim), Duration::ZERO);
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn click_after_idle_starts_choreography_at_input_time_and_parks_after_completion() -> Result<()> {
    use fret_core::{ClockDomain, CueTrigger, PointerButton, PointerId, input::PointerPhase};
    use fret_devtools::{EventFilter, EventTrace};

    let source = r#"@fret(1)
keyframes appear { from { opacity: 0 } to { opacity: 1 } }
export component PlayerHud() {
    state active: Bool = false
    choreography flow(active) {
        from false -> true {
            &panel { play appear duration: 120ms curve: .linear }
            cue("test/arrival") at 80ms
        }
    }
    button &panel(key: "panel", w: 80dp, h: 40dp) {
        on click => set active = true
    }
}
"#;
    let wave = b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0";
    let source = fret_data::UiBlueprint::from_package_files(
        "",
        [
            ("fret.toml", b"[package]\nname = 'hud'\nversion = '1.0.0'\nrole = 'app'\nentry = 'hud.fret'\n[assets]\ninclude = ['assets/test/arrival.wav']\n".as_slice()),
            ("hud.fret", source.as_bytes()),
            ("assets/test/arrival.wav", wave.as_slice()),
        ].map(|(name, bytes)| (name.to_owned(), bytes.to_vec())),
    )?;
    let mut hud = test_hud_with_blueprint(HudBlueprint {
        source,
        cooldown_material: None,
    })?;
    let now = Instant::now();
    let surface = UiSurface::Offscreen {
        width: 900.0,
        height: 680.0,
        scale_factor: 1.0,
    };
    hud.extract(surface, now)?;
    assert_eq!(hud.wake_demand(), WakeDemand::Parked);
    let panel = hud.node("panel").unwrap();
    assert_eq!(hud.mounted_value(panel, "active"), Some(&false.into()));
    let bounds = hud.tree.visual_bounds(panel).unwrap();
    let point = [
        bounds.x + bounds.width / 2.0,
        bounds.y + bounds.height / 2.0,
    ];
    let click = now + Duration::from_secs(4);
    let button = PointerButton::Primary;
    for phase in [PointerPhase::Down(button), PointerPhase::Up(button)] {
        let (reply, _) = hud.dispatch(phase.at(PointerId::Mouse, point), click)?;
        assert_eq!(reply.target, Some(panel), "{phase:?}: {reply:?}");
    }
    assert_eq!(hud.mounted_value(panel, "active"), Some(&true.into()));
    assert_eq!(hud.controls.frame_counter(), 1);
    assert_eq!(
        hud.tree.motion_time_in(ClockDomain::Real),
        Duration::from_secs(4)
    );
    assert_eq!(hud.tree.motion_time_in(ClockDomain::Sim), Duration::ZERO);

    hud.toggle_inspector()?;
    let markers = |hud: &mut Hud| {
        hud.tools
            .event_tap()
            .unwrap()
            .records(EventFilter::Cue)
            .filter(|record| {
                matches!(
                    &record.trace,
                    EventTrace::Cue {
                        trigger: CueTrigger::AnimationMarker,
                        ..
                    }
                )
            })
            .count()
    };
    hud.extract(surface, click)?;
    assert_eq!(hud.tree.style(panel).unwrap().opacity, 0.0);
    assert_eq!(markers(&mut hud), 0);
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    hud.extract(surface, click + Duration::from_millis(60))?;
    assert!((hud.tree.style(panel).unwrap().opacity - 0.5).abs() < 1e-6);
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    hud.extract(surface, click + Duration::from_millis(90))?;
    assert_eq!(hud.wake_demand(), WakeDemand::ContinuousFrame);
    let finished = click + Duration::from_millis(150);
    hud.extract(surface, finished)?;
    assert_eq!(hud.tree.style(panel).unwrap().opacity, 1.0);
    assert!(!hud.tree.animation_running(panel));
    assert_eq!(markers(&mut hud), 1);
    assert_eq!(hud.wake_demand(), WakeDemand::Parked);
    Ok(())
}

pub(super) fn atlas(assets: &mut impl AssetProvider) -> Result<(PanelSprite, AtlasPage)> {
    const PANEL: &str = "panel_frame";
    let bytes = read_asset(assets, ATLAS)?;
    let map = ResourceMap::from_tex_packer(&AssetUri::new(ATLAS)?, bytes.as_ref())?;
    let [page] = map.pages() else {
        return Err("the HUD atlas expects one page".into());
    };
    let missing_panel = || format!("{ATLAS} has no `{PANEL}` sprite");
    let sprite = map.sprite(PANEL).ok_or_else(missing_panel)?;
    if sprite.rotated || sprite.is_trimmed() {
        return Err("the HUD panel expects an unrotated, untrimmed sprite".into());
    }
    let placement = map
        .placement(PANEL, Rect::new(0.0, 0.0, 1.0, 1.0))
        .ok_or_else(missing_panel)?;
    let panel = PanelSprite {
        texture: PANEL_TEXTURE,
        frame: sprite.frame,
        uv: placement.uv,
        nine_slice: placement.nine_slice,
    };
    Ok((panel, page.clone()))
}

pub(super) fn read_fonts(assets: &mut impl AssetProvider) -> Result<Vec<(AssetUri, AssetBytes)>> {
    let mut files = Vec::new();
    for uri in FONT_FILES {
        let bytes = match assets.fetch(uri) {
            AssetStatus::NotFound => continue,
            status => ready(uri, status)?,
        };
        files.push((AssetUri::new(uri)?, bytes));
    }
    Ok(files)
}

pub(super) fn validate_fonts(
    font_files: &[(AssetUri, AssetBytes)],
) -> (
    std::collections::BTreeMap<AssetUri, String>,
    Option<TextLayoutCache>,
) {
    let mut text = TextLayoutCache::new();
    let fonts = text.font_collection_mut();
    let mut families = Vec::new();
    let mut errors = std::collections::BTreeMap::new();
    for (uri, bytes) in font_files {
        let registered = fonts.register_fonts(Blob::new(Arc::new(bytes.clone())), None);
        if registered.is_empty() {
            errors.insert(uri.clone(), format!("{uri} has no readable font faces"));
        } else {
            families.extend(registered.into_iter().map(|(id, _)| id));
        }
    }
    if !errors.is_empty() {
        return (errors, None);
    }
    let fallback = fonts.register_fonts(Blob::new(Arc::new(ttf_noto_sans::REGULAR)), None);
    families.extend(fallback.into_iter().map(|(id, _)| id));
    fonts.set_generic_families(GenericFamily::SansSerif, families.into_iter());
    (errors, Some(text))
}

pub(super) fn build_fonts(font_files: &[(AssetUri, AssetBytes)]) -> Result<TextLayoutCache> {
    let (errors, cache) = validate_fonts(font_files);
    if let Some((_, error)) = errors.into_iter().next() {
        return Err(error.into());
    }
    cache.ok_or_else(|| "failed to initialize HUD fonts".into())
}

pub(super) fn fonts(assets: &mut impl AssetProvider) -> Result<TextLayoutCache> {
    let files = read_fonts(assets)?;
    build_fonts(&files)
}

pub(super) fn read_asset(assets: &mut impl AssetProvider, uri: &str) -> Result<AssetBytes> {
    ready(uri, assets.fetch(uri))
}

fn ready(uri: &str, status: AssetStatus) -> Result<AssetBytes> {
    match status {
        AssetStatus::Ready { bytes, .. } => Ok(bytes),
        AssetStatus::NotFound => Err(format!("{uri} is missing").into()),
        AssetStatus::Pending => Err(format!("{uri} is pending").into()),
        AssetStatus::Error(error) => Err(format!("{uri}: {error}").into()),
    }
}
