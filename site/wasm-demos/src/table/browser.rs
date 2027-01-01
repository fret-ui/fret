//! One hostless workbench shared by the native raster tests and browser presenters.
use crate::{
    frame::{PresentableFrame, Size, next_frame_source_id},
    input,
};
use fret_base::{BaseRuntime, CONTROL_TAGS, UiSurfaceRuntime};
use fret_core::{
    Direction, DirtyFlags, DispatchOptions, FrameClockSample, InputEvent, NodeId, UiAction, UiTree,
    WakeDemand, input::ShortcutPlatform, paint::PaintCache, text::TextLayoutCache,
};
use fret_data::{
    DataStore,
    frame::{SurfaceFrame, SurfaceFrameInput},
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_render::{DamageRegion, DrawList, Rect};
use scene::{Scene, View};
use serde::Serialize;
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;

#[path = "renderer.rs"]
mod renderer;
#[path = "scene.rs"]
mod scene;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;

type Result<T, E = Box<dyn std::error::Error>> = std::result::Result<T, E>;
const BUNDLE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/table.fretb"));

struct Surface {
    tree: UiTree,
    store: DataStore,
    controls: BaseRuntime,
    root: NodeId,
    text: TextLayoutCache,
    paint: PaintCache,
    list: DrawList,
}
impl Surface {
    fn runtime(&mut self) -> UiSurfaceRuntime<'_> {
        UiSurfaceRuntime::new(
            SurfaceFrame {
                tree: &mut self.tree,
                store: &mut self.store,
                text: &mut self.text,
                paint_cache: &mut self.paint,
                draw_list: &mut self.list,
            },
            &mut self.controls,
        )
    }
}

#[derive(Serialize)]
struct Telemetry<'a> {
    preset: &'static str,
    theme: &'static str,
    filter: &'static str,
    cursor: &'static str,
    summary: &'a str,
    focus_label: &'a str,
    selected: usize,
    unit: &'static str,
    draw_commands: usize,
    draw_calls: Option<u32>,
}
#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
pub struct TableWeb {
    ui: Surface,
    mount: MountedBundle,
    scene: Scene,
    renderer: renderer::Renderer,
    source: u64,
    size: Size,
    epoch: u64,
    last_raf_ns: Option<u64>,
    parked: bool,
    painted: u64,
    damage: DamageRegion,
    draw_calls: Option<u32>,
    theme: &'static str,
    chrome_dirty: bool,
}

fn publish_chrome(store: &mut DataStore, scene: &Scene, theme: &str) -> Result<()> {
    let (title, hint) = scene.heading();
    for (key, value) in [
        ("studio.theme", theme),
        ("studio.title", title),
        ("studio.hint", hint),
        ("studio.facet", scene.filter()),
    ] {
        let path = store.path(key);
        store.try_set(path, value.into())?;
    }
    Ok(())
}
fn publish_status(store: &mut DataStore, scene: &Scene) -> Result<()> {
    let (count, unit) = scene.selected();
    let summary = store.path("studio.summary");
    let selection = store.path("studio.selection");
    store.try_set(summary, scene.summary.as_str().into())?;
    store.try_set(selection, format!("{count} {unit} selected").into())?;
    Ok(())
}
impl TableWeb {
    fn mount(inter: &[u8], mono: &[u8], mac: bool, reduced: bool) -> Result<Self> {
        let mut text = TextLayoutCache::new();
        for font in [inter, mono] {
            if text.register_font_bytes(font) == 0 {
                return Err("Invalid asset workbench font".into());
            }
        }
        let mut tree = UiTree::new();
        tree.set_shortcut_platform(if mac {
            ShortcutPlatform::MacOs
        } else {
            ShortcutPlatform::Control
        });
        tree.set_reduced_motion(reduced);
        let mut store = DataStore::new();
        let scene = Scene::new(scene::PRESETS[0])?;
        publish_chrome(&mut store, &scene, "dark")?;
        publish_status(&mut store, &scene)?;
        let paths = [
            "studio.theme",
            "studio.title",
            "studio.hint",
            "studio.facet",
            "studio.summary",
            "studio.selection",
        ]
        .map(|s| store.path(s));
        let tags = [
            CONTROL_TAGS,
            &[fret_table::DATA_TABLE_TAG, fret_grid::DATA_GRID_TAG],
        ]
        .concat();
        let assets: &[([u8; 16], &[u8])] = include!(concat!(env!("OUT_DIR"), "/table_icons.rs"));
        let icons = assets
            .iter()
            .map(|&(digest, bytes)| {
                Ok((
                    digest,
                    fret_render::Icon::from_svg_bytes(bytes).ok_or("Invalid studio icon")?,
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mount = FretBundle::from_fretb(BUNDLE, &Default::default())?.mount(
            "Workbench",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(&tags)
                .with_extern_paths(&paths)
                .with_actions(&["studio.filter"])
                .with(|o| o.icons = &icons),
        )?;
        let root = mount.root();
        let mut controls = BaseRuntime::default();
        controls.attach_bundle(&mut tree, &mut store, &mount)?;
        let renderer = renderer::Renderer::new(
            mount
                .named_node("canvas")
                .ok_or("Missing workbench canvas")?,
        )?;
        let mut paint = PaintCache::new();
        paint.enable_damage_tracking();
        Ok(Self {
            ui: Surface {
                tree,
                store,
                controls,
                root,
                text,
                paint,
                list: DrawList::new(),
            },
            mount,
            scene,
            renderer,
            source: next_frame_source_id(),
            size: Size::with_max_edge(1440., 800., 1., 4096),
            epoch: 0,
            last_raf_ns: None,
            parked: false,
            painted: 0,
            damage: DamageRegion::FULL,
            draw_calls: None,
            theme: "dark",
            chrome_dirty: false,
        })
    }
    fn canvas_focused(&self) -> bool {
        self.ui.tree.focused().is_none_or(|id| {
            id == self.renderer.canvas || self.ui.tree.parent(id) == Some(self.renderer.canvas)
        })
    }
    fn cancel_interaction(&mut self) {
        let ui = &mut self.ui;
        let pointer = ui
            .tree
            .drag_session()
            .map(|session| session.pointer())
            .or_else(|| self.scene.drag.as_ref().map(|d| d.id));
        if let Some(id) = pointer {
            ui.controls.dispatch(
                &mut ui.tree,
                &mut ui.store,
                ui.root,
                InputEvent::PointerCancel { id },
                DispatchOptions::default(),
            );
            self.parked = false;
        }
        self.scene.cancel();
    }
    fn dispatch(&mut self, event: InputEvent) -> Result<bool> {
        self.parked = false;
        let ui = &mut self.ui;
        let allow = |_: &UiTree, _, node, payload: &fret_core::input::DragPayload, zone| {
            matches!(&self.scene.view, View::Grid(g)
                if g.matrix && self.scene.hover.is_some() && g.grid.allows_drop_from(&g.grid, node, payload, zone))
        };
        let response = ui.controls.dispatch(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event,
            DispatchOptions::default().with_drop_allowed(&allow),
        );
        let batch = ui.runtime().publish([&mut self.mount], |_, _, _, _| {})?;
        let mut filter = None;
        for item in batch.actions() {
            if !item.is_deliverable_in(&ui.tree) {
                continue;
            }
            match &item.action {
                UiAction::Trigger {
                    payload: Some(v), ..
                } => {
                    if let Some(value) = v.as_str() {
                        filter = Some(value.to_owned());
                    }
                }
                UiAction::DragEnd {
                    destination,
                    payload,
                    ..
                } if payload.kind() == fret_grid::GRID_ITEM_DRAG => {
                    if let View::Grid(g) = &mut self.scene.view {
                        // Applying a drop retires the old empty slot and its node mapping.
                        let target = g
                            .plan
                            .tiles()
                            .iter()
                            .find(|t| g.grid.node(t.slot()) == Some(destination.target()))
                            .map(|t| t.cell());
                        if g.grid.apply_drop(&ui.tree, &item.action, None)? {
                            g.moved = target;
                            self.scene.dirty = true;
                        }
                    }
                }
                _ => {}
            }
        }
        if let Some(value) = filter {
            self.set_filter(&value)?;
        }
        Ok(response.consumed)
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
        let (selected, unit) = self.scene.selected();
        Telemetry {
            preset: self.scene.preset,
            theme: self.theme,
            filter: self.scene.filter(),
            cursor: self.scene.cursor(),
            summary: &self.scene.summary,
            focus_label: if self.canvas_focused() {
                &self.scene.focus_label
            } else {
                ""
            },
            selected,
            unit,
            draw_commands: self.ui.list.commands().len(),
            draw_calls: self.draw_calls,
        }
    }
    fn rtl(&self) -> bool {
        self.ui.tree.root_direction() == Direction::Rtl
    }
    fn advance(&mut self, now_ms: f64) -> Result<Option<f64>> {
        // A presenter retry or a backend switch can request the last frame again.
        if self.parked && !self.scene.dirty && !self.renderer.dirty {
            return Ok(None);
        }
        self.epoch += 1;
        let ui = &mut self.ui;
        let raw = if now_ms.is_finite() && now_ms >= 0. {
            (now_ms * 1e6) as u64
        } else {
            ui.tree.frame_monotonic_ns()
        };
        let now = raw.max(ui.tree.frame_monotonic_ns());
        let dt = self
            .last_raf_ns
            .replace(now)
            .map_or(0., |prev| (now.saturating_sub(prev) as f32 / 1e9).min(0.05));
        let input = SurfaceFrameInput::new(ui.root, self.size.viewport(), self.size.scale, dt)
            .with_clock(FrameClockSample {
                frame_epoch: self.epoch,
                dt_seconds: dt,
                monotonic_ns: now,
            });
        ui.tree.admit_anim_frame_requests(ui.root);
        let mut rt = ui.runtime();
        rt.set_frame_metrics(input);
        rt.advance(Duration::from_secs_f32(dt));
        let scene = &mut self.scene;
        let mount = &mut self.mount;
        let renderer = &mut self.renderer;
        let chrome_changed = std::mem::take(&mut self.chrome_dirty);
        if chrome_changed {
            publish_chrome(rt.frame.store, scene, self.theme)?;
        }
        // Layout feedback only publishes pending container queries. Resolve
        // changed chrome geometry first, then publish the current viewport's
        // footer through the normal mount pass, including scroll-only frames.
        if chrome_changed || input.needs_layout(rt.frame.tree, rt.frame.text) {
            rt.flush([&mut *mount])?;
            rt.layout_for_input(input, SurfaceFrameInput::layout)?;
        }
        if scene.dirty || rt.frame.tree.bounds(renderer.canvas) != Some(scene.bounds) {
            scene.layout(rt.frame.tree, renderer.canvas)?;
            publish_status(rt.frame.store, scene)?;
            renderer.dirty = true;
        }
        rt.flush([&mut *mount])?;
        let result = rt.finish_with_layout_feedback(
            input,
            (scene, mount, renderer),
            |_, input, tree, text| input.layout(tree, text),
            |(_, mount, _), rt| Ok::<_, Box<dyn std::error::Error>>(rt.flush([&mut **mount])?),
            |(scene, mount, renderer), frame| {
                renderer.prepare(scene, mount, frame, input.scale_factor())?;
                Ok(Some(renderer))
            },
        )?;
        ui.tree.drain_cues().for_each(drop);
        if result.repainted {
            self.painted += 1;
            self.damage = ui.paint.damage_region();
        }
        self.parked = matches!(result.wake, WakeDemand::Parked);
        Ok(match result.wake {
            WakeDemand::Parked => None,
            WakeDemand::ContinuousFrame => Some(0.),
            WakeDemand::OneShotDeadline { deadline_ns } => {
                Some(deadline_ns.saturating_sub(now) as f64 / 1e6)
            }
        })
    }
}

#[cfg_attr(target_arch = "wasm32", wasm_bindgen)]
impl TableWeb {
    #[cfg_attr(target_arch = "wasm32", wasm_bindgen(constructor))]
    pub fn new(inter: &[u8], mono: &[u8], mac: bool, reduced: bool) -> Result<Self, String> {
        Self::mount(inter, mono, mac, reduced).map_err(|e| e.to_string())
    }
    pub fn sync_clock(&mut self, now_ms: f64) {
        if now_ms.is_finite() && now_ms >= 0. {
            let now = (now_ms * 1e6) as u64;
            self.ui.tree.sample_frame_time(now);
            self.ui.controls.sample_timer_time(&self.ui.tree, now);
        }
    }
    pub fn tick(&mut self, now_ms: f64) -> Result<Option<f64>, String> {
        self.advance(now_ms).map_err(|e| e.to_string())
    }
    pub fn resize(&mut self, width: f32, height: f32, dpr: f32) {
        let size = Size::with_max_edge(width, height, dpr, 4096);
        if size != self.size {
            self.cancel_interaction();
            self.size = size;
            self.ui
                .tree
                .mark_dirty(self.ui.root, DirtyFlags::LAYOUT | DirtyFlags::PAINT);
        }
    }
    pub fn set_preset(&mut self, name: &str) -> Result<(), String> {
        if !scene::PRESETS.contains(&name) {
            return Err("Unknown asset view".into());
        }
        self.cancel_interaction();
        if let View::Grid(g) = &mut self.scene.view
            && g.matrix
        {
            g.grid.detach_nodes(&mut self.ui.tree, |_, _| {});
        }
        if self.scene.preset == name {
            self.scene.reset().map_err(|e| e.to_string())?;
        } else {
            // Release the previous backing data before growing WASM memory.
            self.scene = Scene::empty(name).map_err(|e| e.to_string())?;
            self.scene.populate().map_err(|e| e.to_string())?;
        }
        self.chrome_dirty = true;
        self.last_raf_ns = None;
        Ok(())
    }
    pub fn set_theme(&mut self, name: &str) -> Result<(), String> {
        self.theme = match name {
            "dark" => "dark",
            "light" => "light",
            "high-contrast" => "high-contrast",
            _ => return Err("Unknown theme".into()),
        };
        self.chrome_dirty = true;
        self.scene.dirty = true;
        Ok(())
    }
    pub fn set_rtl(&mut self, rtl: bool) {
        self.cancel_interaction();
        self.ui
            .tree
            .set_root_language(if rtl { Direction::Rtl } else { Direction::Ltr }, None);
    }
    pub fn set_filter(&mut self, value: &str) -> Result<(), String> {
        self.cancel_interaction();
        self.scene.set_filter(value).map_err(|e| e.to_string())?;
        self.chrome_dirty = true;
        Ok(())
    }
    pub fn select_all(&mut self) {
        self.cancel_interaction();
        self.scene.select_all();
    }
    pub fn clear_selection(&mut self) {
        self.cancel_interaction();
        self.scene.clear();
    }
    pub fn has_selection_or_drag(&self) -> bool {
        self.ui.tree.drag_session().is_some()
            || self.scene.drag.is_some()
            || self.scene.selected().0 != 0
    }
    pub fn pointer(
        &mut self,
        kind: &str,
        device: &str,
        id: u32,
        button: i16,
        sample: &[f32],
        bits: u8,
    ) -> Result<bool, String> {
        let pointer = input::pointer_id(device, id);
        if self.scene.drag.as_ref().is_some_and(|d| d.id != pointer) {
            return Ok(false);
        }
        if matches!(kind, "pointercancel" | "pointerleave") {
            let active = self.scene.drag.is_some() || self.ui.tree.drag_session().is_some();
            self.cancel_interaction();
            if active && kind == "pointercancel" {
                return Ok(true);
            }
            let event = if kind == "pointerleave" {
                InputEvent::PointerLeave { id: pointer }
            } else {
                InputEvent::PointerCancel { id: pointer }
            };
            return self.dispatch(event).map_err(|e| e.to_string());
        }
        let [x, y, ..] = *sample else {
            return Ok(false);
        };
        let dx = sample.get(2).copied().unwrap_or_default();
        let dy = sample.get(3).copied().unwrap_or_default();
        if ![x, y, dx, dy].into_iter().all(f32::is_finite)
            || !matches!(kind, "pointerdown" | "pointerup" | "pointermove")
        {
            return Ok(false);
        }
        let r = self.scene.bounds;
        let rtl = self.rtl();
        let mods = input::modifiers(bits);
        self.ui.tree.set_input_modifiers(mods);
        let p = [if rtl { r.width - (x - r.x) } else { x - r.x }, y - r.y];
        let matrix = matches!(&self.scene.view, View::Grid(g) if g.matrix);
        let inside = r.contains(x, y);
        if kind == "pointerdown" && inside && button == 0 {
            if self.scene.drag.is_some() {
                self.cancel_interaction();
            }
            self.ui.tree.set_focus(Some(self.renderer.canvas));
        }
        if matrix
            && !self.scene.in_content(p)
            && kind == "pointerup"
            && (self.ui.tree.drag_session().is_some()
                || matches!(
                    self.scene.drag.as_ref().map(|d| d.gesture),
                    Some(scene::Gesture::Transfer(_))
                ))
        {
            self.cancel_interaction();
            return Ok(true);
        }
        let old = self.scene.hover;
        let consumed = (kind != "pointerdown" || button == 0)
            && self.scene.pointer(&self.ui.tree, kind, pointer, p, mods);
        if old != self.scene.hover {
            self.renderer.dirty = true;
            self.ui
                .tree
                .mark_dirty(self.renderer.canvas, DirtyFlags::PAINT);
        }
        if consumed {
            return Ok(true);
        }
        if matrix && inside && !self.scene.in_content(p) {
            // The matrix mounts into the full canvas. Treat entering the track
            // as leaving its item surface, preserving capture for re-entry.
            return match kind {
                "pointerdown" => Ok(true),
                "pointermove" => self
                    .dispatch(InputEvent::PointerLeave { id: pointer })
                    .map_err(|e| e.to_string()),
                _ => self
                    .dispatch(InputEvent::PointerCancel { id: pointer })
                    .map_err(|e| e.to_string()),
            };
        }
        let mirror = rtl && matrix && inside;
        let xy = [if mirror { p[0] + r.x } else { x }, y];
        let delta = [if mirror { -dx } else { dx }, dy];
        if let Some(event) = input::pointer(kind, device, id, button, &xy, &delta) {
            self.dispatch(event).map_err(|e| e.to_string())
        } else {
            Ok(false)
        }
    }
    pub fn wheel(&mut self, x: f32, y: f32, dx: f32, dy: f32, bits: u8) -> bool {
        if ![x, y, dx, dy].into_iter().all(f32::is_finite) || !self.scene.bounds.contains(x, y) {
            return false;
        }
        let (dx, dy) = if bits & 1 != 0 && dx == 0. {
            (dy, 0.)
        } else {
            (dx, dy)
        };
        let dx = if self.rtl() { -dx } else { dx };
        let limit = self.scene.content();
        let size = self.scene.viewport();
        let old = self.scene.scroll;
        self.scene.scroll = std::array::from_fn(|i| {
            (old[i] + f64::from([dx, dy][i])).clamp(0., (limit[i] - size[i]).max(0.))
        });
        let changed = self.scene.scroll != old;
        self.scene.dirty |= changed;
        changed
    }
    pub fn trackpad_scroll(
        &mut self,
        x: f32,
        y: f32,
        dx: f32,
        dy: f32,
        bits: u8,
        _phase: &str,
    ) -> bool {
        self.wheel(x, y, dx, dy, bits)
    }
    // Leave browser zoom intact for precision pinch gestures.
    pub fn pinch(&self, _x: f32, _y: f32, _delta: f64, _state: &str) -> bool {
        false
    }
    pub fn key_down(
        &mut self,
        key: &str,
        code: &str,
        bits: u8,
        repeat: bool,
    ) -> Result<bool, String> {
        if key == "Escape" {
            let handled = self.has_selection_or_drag();
            self.clear_selection();
            self.dispatch(input::keyboard(key, code, bits, true, repeat))
                .map_err(|e| e.to_string())?;
            return Ok(handled);
        }
        if bits & 10 != 0 && key.eq_ignore_ascii_case("a") {
            self.select_all();
            return Ok(true);
        }
        if bits == 0
            && let Some(preset) = key
                .parse::<usize>()
                .ok()
                .and_then(|n| scene::PRESETS.get(n.wrapping_sub(1)))
        {
            if !repeat {
                self.set_preset(preset)?;
            }
            return Ok(true);
        }
        if self.canvas_focused() && self.scene.key(key, input::modifiers(bits), self.rtl()) {
            return Ok(true);
        }
        self.dispatch(input::keyboard(key, code, bits, true, repeat))
            .map_err(|e| e.to_string())
    }
    pub fn key_up(&mut self, key: &str, code: &str, bits: u8) -> Result<bool, String> {
        self.dispatch(input::keyboard(key, code, bits, false, false))
            .map_err(|e| e.to_string())
    }
    pub fn window_focus(&mut self, focused: bool) -> Result<(), String> {
        if !focused {
            self.cancel_interaction();
        }
        self.dispatch(InputEvent::WindowFocus(focused))
            .map_err(|e| e.to_string())?;
        Ok(())
    }
    #[cfg(target_arch = "wasm32")]
    pub fn telemetry(&self) -> Result<JsValue, JsError> {
        serde_wasm_bindgen::to_value(&self.snapshot()).map_err(crate::error)
    }
}
