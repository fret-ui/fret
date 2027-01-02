#[cfg(test)]
#[path = "../support/ux_smoke.rs"]
mod ux_smoke;

use std::{
    sync::mpsc,
    time::{Duration, Instant},
};

use fret_core::{
    InputDeviceId, InputEvent, InputResponse, KeyCode, KeyStroke, Modifiers, NodeId, PointerButton,
    PointerId,
    input::{PointerPhase, PointerSequenceKey},
    text::TextLayoutCache,
};
use fret_data::frame::SurfaceFrameInput;
use fret_host::{
    HostWindowId, SurfaceId,
    session::{HostApp, HostCommand, HostedSurface},
};
use fret_render::{DrawCmd, Isolation, Rect, UiSurface};
use fret_wgpu::{FrameStats, PassTargetKey, UiPassState, WgpuUiRenderer};

use super::scene::{COLOR_FORMAT, texture};
use super::{CONSOLE, Editor, PREVIEW, Result, SCENE, SCENE_TEXTURES, SIZE, find, frame_input};

const TARGET: PassTargetKey = PassTargetKey::new(COLOR_FORMAT);
const TIMEOUT: Duration = Duration::from_secs(10);
const NARROW_SIZE: [u32; 2] = [880, 760];

struct HeadlessEditor {
    app: Box<Editor>,
    text: TextLayoutCache,
    now: Instant,
}

impl HeadlessEditor {
    fn new() -> Result<super::EditorBundle<Self>> {
        let mut text = super::editor_fonts(false);
        let (app, scene, console, preview) = Editor::new(&mut text)?;
        let now = Instant::now();
        Ok((Box::new(Self { app, text, now }), scene, console, preview))
    }

    fn frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        size: [u32; 2],
        elapsed: Duration,
    ) -> Result<Vec<HostCommand>> {
        let mut input = frame_input(ui.root, size);
        input.delta_seconds = elapsed.as_secs_f32();
        self.frame_with_input(id, ui, input, elapsed)
    }

    fn frame_with_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        elapsed: Duration,
    ) -> Result<Vec<HostCommand>> {
        match id {
            SCENE => self.app.prepare_scene(ui, input, &mut self.text)?,
            CONSOLE => self
                .app
                .prepare_console_frame(id, ui, input, &mut self.text)?,
            PREVIEW => self.app.prepare_preview(ui)?,
            _ => self.app.prepare_instance(id, ui)?,
        }
        let commands = if ui.store.has_pending_publication(&ui.tree) {
            let mut response = InputResponse::default();
            let commands = ui.settle_input_with_app(
                self.app.as_mut(),
                &mut Default::default(),
                (HostWindowId::PRIMARY, id),
                None,
                &mut response,
                &mut self.text,
            );
            if response.suppressed {
                return Err("Editor frame failed to publish pending effects".into());
            }
            commands
        } else {
            Vec::new()
        };
        self.now += elapsed;
        ui.step_with_app_at(id, input, self.now, &mut self.text, self.app.as_mut())?;
        Ok(commands)
    }

    fn dispatch(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        event: InputEvent,
    ) -> Result<(InputResponse, Vec<HostCommand>)> {
        let size = ui
            .tree
            .bounds(ui.root)
            .map_or(SIZE, |r| [r.width as u32, r.height as u32]);
        let input = frame_input(ui.root, size);
        let (response, mut commands) = self.dispatch_input(id, ui, input, event)?;
        commands.extend(self.frame(id, ui, size, Duration::ZERO)?);
        Ok((response, commands))
    }

    fn dispatch_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        event: InputEvent,
    ) -> Result<(InputResponse, Vec<HostCommand>)> {
        self.dispatch_pointer_input(id, ui, input, (InputDeviceId::DEFAULT, None), event)
    }

    fn dispatch_pointer_input(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        (device, press): (InputDeviceId, Option<PointerSequenceKey>),
        event: InputEvent,
    ) -> Result<(InputResponse, Vec<HostCommand>)> {
        ui.prepare_input_layout(id, &event, input, &mut self.text, self.app.as_mut())?;
        if self.app.intercept_input_for_device(id, ui, device, &event) {
            let mut response = InputResponse::default();
            response.consumed = true;
            response.pointer_device = device;
            return Ok((response, Vec::new()));
        }
        let mut response = ui.controls.dispatch_for_pointer(
            &mut ui.tree,
            &mut ui.store,
            ui.root,
            event.clone(),
            Default::default(),
            (Some(device), press),
        );
        let commands = ui.settle_input_with_app(
            self.app.as_mut(),
            &mut Default::default(),
            (HostWindowId::PRIMARY, id),
            Some(&event),
            &mut response,
            &mut self.text,
        );
        Ok((response, commands))
    }

    fn scaled_frame(
        &mut self,
        id: SurfaceId,
        ui: &mut HostedSurface,
        size: [u32; 2],
        text: f32,
        hud: f32,
    ) -> Result<()> {
        let mut input = frame_input(ui.root, size);
        let env = fret_data::SurfaceEnvironment::new(input.viewport, 1.0, 1.0)
            .with_hud_scale(hud)
            .with_font_scale(text);
        ui.store.set_surface_environment(&ui.tree, ui.root, env);
        input.viewport = env.viewport;
        for _ in 0..3 {
            self.frame_with_input(id, ui, input, Duration::from_millis(200))?;
        }
        Ok(())
    }

    fn choose_stage(&mut self, preview: &mut HostedSurface) -> Result<()> {
        let trigger = self.app.preview.trigger;
        click(self, PREVIEW, preview, trigger)?;
        self.frame(PREVIEW, preview, [432, 400], Duration::from_millis(200))?;
        self.dispatch(PREVIEW, preview, InputEvent::TextCommit("Sta".into()))?;
        key(
            self,
            PREVIEW,
            preview,
            KeyCode::Arrow(fret_core::NavDirection::Down),
            Modifiers::default(),
        )?;
        key(self, PREVIEW, preview, KeyCode::Enter, Modifiers::default())?;
        self.frame(PREVIEW, preview, [432, 400], Duration::from_millis(200))?;
        if self.app.workspace.document.targets.preview.mesh != "stage" {
            return Err("Stage assignment failed".into());
        }
        Ok(())
    }

    fn interactive_snapshots(
        &mut self,
        scene: &mut HostedSurface,
        mut capture: impl FnMut(&mut Self, &mut HostedSurface, [u32; 2], &str) -> Result<()>,
    ) -> Result<()> {
        let settle = Duration::from_millis(200);
        let context_panel = find(scene, "context_panel")?;
        self.open_outliner_context(scene, 0)?;
        self.frame(SCENE, scene, SIZE, settle)?;
        if !scene.tree.layers().contains(context_panel) {
            return Err("Outliner context menu did not open".into());
        }
        capture(self, scene, SIZE, "editor-context-menu")?;
        key(self, SCENE, scene, KeyCode::Escape, Modifiers::default())?;
        self.frame(SCENE, scene, SIZE, settle)?;
        if scene.tree.layers().contains(context_panel) {
            return Err("Outliner context menu did not close".into());
        }
        let palette = super::palette::control(scene).ok_or("Missing palette control")?;
        let mut palette_trigger = palette
            .part(fret_base::PartId("trigger"))
            .ok_or("Missing palette trigger")?;
        if scene.tree.style(palette_trigger).map(|s| s.display_mode)
            == Some(fret_core::layout::DisplayMode::Contents)
            && let Some(&wrapped) = scene
                .tree
                .children(palette_trigger)
                .iter()
                .find(|&&child| scene.tree.focus_mode(child) != fret_core::FocusMode::None)
        {
            palette_trigger = wrapped;
        }
        let palette_panel = palette
            .part(fret_base::PartId("content"))
            .ok_or("Missing palette panel")?;
        for (trigger, layer, name) in [
            (
                super::color_trigger(scene)?,
                find(scene, "color-picker-panel")?,
                "editor-color-picker",
            ),
            (palette_trigger, palette_panel, "editor-command-palette"),
        ] {
            click(self, SCENE, scene, trigger)?;
            self.frame(SCENE, scene, SIZE, settle)?;
            if !scene.tree.layers().contains(layer) {
                return Err(format!("{name} did not open").into());
            }
            capture(self, scene, SIZE, name)?;
            key(self, SCENE, scene, KeyCode::Escape, Modifiers::default())?;
            self.frame(SCENE, scene, SIZE, settle)?;
            if scene.tree.layers().contains(layer) {
                return Err(format!("{name} did not close").into());
            }
        }
        self.frame(SCENE, scene, NARROW_SIZE, Duration::ZERO)?;
        capture(self, scene, NARROW_SIZE, "editor-inspector-narrow-280")?;
        self.frame(SCENE, scene, SIZE, Duration::ZERO)?;
        Ok(())
    }

    fn open_outliner_context(&mut self, scene: &mut HostedSurface, object: u64) -> Result<()> {
        self.frame(SCENE, scene, SIZE, Duration::ZERO)?;
        let row = self
            .app
            .workspace
            .hierarchy
            .view()
            .row_node_by_key(&fret_base::RowKey::Uint(object))
            .ok_or("Missing Outliner row")?;
        let position = center(scene, row);
        for phase in [
            PointerPhase::Down(PointerButton::Secondary),
            PointerPhase::Up(PointerButton::Secondary),
        ] {
            point(self, SCENE, scene, phase, position)?;
        }
        Ok(())
    }
}

fn center(ui: &HostedSurface, node: NodeId) -> [f32; 2] {
    let rect = ui
        .tree
        .visual_bounds(node)
        .unwrap_or_else(|| panic!("geometry for {:?}", ui.tree.key(node)));
    [rect.x + rect.width * 0.5, rect.y + rect.height * 0.5]
}

fn point(
    editor: &mut HeadlessEditor,
    id: SurfaceId,
    ui: &mut HostedSurface,
    phase: PointerPhase,
    p: [f32; 2],
) -> Result<Vec<HostCommand>> {
    Ok(editor.dispatch(id, ui, phase.at(PointerId::Mouse, p))?.1)
}

fn click(
    editor: &mut HeadlessEditor,
    id: SurfaceId,
    ui: &mut HostedSurface,
    node: NodeId,
) -> Result<Vec<HostCommand>> {
    let _ = ui.tree.scroll_into_view(ui.root, node);
    let size = ui
        .tree
        .bounds(ui.root)
        .map_or(SIZE, |r| [r.width as u32, r.height as u32]);
    editor.frame(id, ui, size, Duration::ZERO)?;
    let p = center(ui, node);
    point(
        editor,
        id,
        ui,
        PointerPhase::Down(PointerButton::Primary),
        p,
    )?;
    point(editor, id, ui, PointerPhase::Up(PointerButton::Primary), p)
}

fn key(
    editor: &mut HeadlessEditor,
    id: SurfaceId,
    ui: &mut HostedSurface,
    code: KeyCode,
    modifiers: Modifiers,
) -> Result<Vec<HostCommand>> {
    let stroke = KeyStroke {
        physical_key: None,
        key: code,
        modifiers,
    };
    let commands = editor
        .dispatch(
            id,
            ui,
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
        )?
        .1;
    editor.dispatch(id, ui, InputEvent::KeyUp { stroke })?;
    Ok(commands)
}

fn keyed_click(
    editor: &mut HeadlessEditor,
    id: SurfaceId,
    ui: &mut HostedSurface,
    name: &str,
) -> Result<Vec<HostCommand>> {
    let node = find(ui, name)?;
    click(editor, id, ui, node)
}

struct Gpu {
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: WgpuUiRenderer,
    pass: UiPassState,
    output: wgpu::Texture,
    view: wgpu::TextureView,
    reads_pixels: bool,
}

impl Gpu {
    fn new(adapter: &wgpu::Adapter) -> Result<Box<Self>> {
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let renderer = WgpuUiRenderer::new(&device, adapter)?;
        let mut pass = renderer.create_pass_state();
        pass.set_glyph_display_transfer(fret_render::ColorTransfer::Srgb);
        let output = Self::output_texture(&device, SIZE);
        let view = output.create_view(&Default::default());
        Ok(Box::new(Self {
            device,
            queue,
            renderer,
            pass,
            output,
            view,
            reads_pixels: adapter.get_info().backend != wgpu::Backend::Noop,
        }))
    }

    fn output_texture(device: &wgpu::Device, size: [u32; 2]) -> wgpu::Texture {
        texture(
            device,
            "Editor smoke output",
            size,
            COLOR_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        )
    }

    fn step_editor(
        &mut self,
        editor: &mut HeadlessEditor,
        id: SurfaceId,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
        encoder: &mut wgpu::CommandEncoder,
    ) -> Result<()> {
        let HeadlessEditor { app, text, now } = editor;
        match id {
            SCENE => {
                app.prepare_scene(ui, input, text)?;
                fret_wgpu::studio_materials::register_studio_materials_for_frame(
                    &self.device,
                    &mut self.renderer,
                    TARGET,
                );
                app.workspace.draw_scene(
                    ui,
                    &self.device,
                    &self.queue,
                    &mut self.renderer,
                    encoder,
                );
            }
            CONSOLE => app.prepare_console_frame(id, ui, input, text)?,
            PREVIEW => app.prepare_preview(ui)?,
            _ => app.prepare_instance(id, ui)?,
        }
        *now += Duration::from_secs_f32(input.delta_seconds);
        ui.step_with_app_at(id, input, *now, text, app.as_mut())?;
        Ok(())
    }

    fn frame(
        &mut self,
        editor: &mut HeadlessEditor,
        id: SurfaceId,
        ui: &mut HostedSurface,
        size: [u32; 2],
    ) -> Result<(FrameStats, wgpu::SubmissionIndex)> {
        if [self.output.width(), self.output.height()] != size {
            self.output = Self::output_texture(&self.device, size);
            self.view = self.output.create_view(&Default::default());
        }
        let mut encoder = self.device.create_command_encoder(&Default::default());
        let mut input = offscreen_input(ui.root, size);
        if let Some(scale) = ui
            .store
            .surface_environment_path(ui.tree.id(), ui.root, "$env.font-scale")
            .and_then(|path| ui.store.get(path))
            .and_then(fret_core::UiValue::as_f64)
        {
            input.viewport = input
                .viewport
                .with_root_font_size(input.viewport.root_font_size() * scale as f32);
        }
        input.delta_seconds = 1.0 / 60.0;
        self.step_editor(editor, id, ui, input, &mut encoder)?;
        let renderer = &mut self.renderer;
        renderer.prepare_with_resolver(
            &mut self.pass,
            &self.queue,
            ui.draw_list(),
            TARGET,
            input.render_surface(),
            &editor.text,
        )?;
        renderer.prepare_layers(
            &mut self.pass,
            &mut encoder,
            size,
            fret_wgpu::BackdropSource::Clear(wgpu::Color::BLACK),
        )?;
        let stats = self.pass.last_stats();
        ui.frame_stats = stats;
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &self.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            renderer.render_screen(
                &self.pass,
                &mut fret_wgpu::UiRenderPass::new(&mut pass, size),
            )?;
        }
        let submission = self
            .queue
            .submit([encoder.finish()])
            .ok_or("editor headless GPU submission was rejected")?;
        Ok((stats, submission))
    }

    fn wait(&self, submission: wgpu::SubmissionIndex) -> Result<()> {
        self.device.poll(wgpu::PollType::Wait {
            submission_index: Some(submission),
            timeout: Some(TIMEOUT),
        })?;
        Ok(())
    }

    fn pixels(&self) -> Result<Vec<u8>> {
        let size = self.output.size();
        let stride = (size.width * 4).div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT)
            * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let buffer = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("Editor smoke readback"),
            size: u64::from(stride) * u64::from(size.height),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.output.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(stride),
                    rows_per_image: None,
                },
            },
            size,
        );
        let submission = self
            .queue
            .submit([encoder.finish()])
            .ok_or("editor headless readback submission was rejected")?;
        let (tx, rx) = mpsc::channel();
        buffer.map_async(wgpu::MapMode::Read, .., move |result| {
            let _ = tx.send(result);
        });
        self.wait(submission)?;
        rx.recv_timeout(TIMEOUT)??;
        let mapping = buffer.get_mapped_range(..)?;
        let pixels = mapping
            .chunks_exact(stride as usize)
            .flat_map(|row| row[..size.width as usize * 4].iter().copied())
            .collect();
        Ok(pixels)
    }

    fn dump_frame(
        &mut self,
        editor: &mut HeadlessEditor,
        id: SurfaceId,
        ui: &mut HostedSurface,
        size: [u32; 2],
        path: &std::path::Path,
    ) -> Result<()> {
        let (_, submission) = self.frame(editor, id, ui, size)?;
        self.wait(submission)?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        Self::write_png(path, size, &self.pixels()?)
    }

    fn write_png(path: &std::path::Path, size: [u32; 2], rgba: &[u8]) -> Result<()> {
        let file = std::fs::File::create(path)?;
        let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), size[0], size[1]);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header()?;
        writer.write_image_data(rgba)?;
        Ok(())
    }
}

fn offscreen_input(root: NodeId, [width, height]: [u32; 2]) -> SurfaceFrameInput {
    frame_input(root, [width, height]).for_surface(UiSurface::Offscreen {
        width: width as f32,
        height: height as f32,
        scale_factor: 1.0,
    })
}

fn scene_bounds(ui: &HostedSurface) -> Result<Rect> {
    ui.draw_list()
        .commands()
        .iter()
        .find_map(|command| match command {
            DrawCmd::ExternalTexture {
                bounds, texture, ..
            } if *texture == super::scene::TEXTURE => Some(*bounds),
            _ => None,
        })
        .ok_or_else(|| "Editor draw list does not sample the 3D scene".into())
}

fn viewport_extent(editor: &HeadlessEditor, ui: &HostedSurface) -> Result<[f32; 2]> {
    let bounds = ui
        .tree
        .bounds(editor.app.workspace.viewport)
        .ok_or("Missing editor viewport layout")?;
    Ok([bounds.width, bounds.height])
}

fn scene_pixels(gpu: &Gpu, bounds: Rect) -> Result<Vec<[u8; 4]>> {
    let width = gpu.output.width();
    let height = gpu.output.height();
    let bounds = bounds
        .intersection(Rect::new(0.0, 0.0, width as f32, height as f32))
        .ok_or("Editor scene is outside the offscreen attachment")?;
    let left = bounds.x.ceil() as usize;
    let right = (bounds.x + bounds.width).floor() as usize;
    let top = bounds.y.ceil() as usize;
    let bottom = (bounds.y + bounds.height).floor() as usize;
    if left >= right || top >= bottom {
        return Err("Editor scene has no interior pixels".into());
    }
    let rgba = gpu.pixels()?;
    let stride = width as usize * 4;
    let pixels: Vec<_> = rgba
        .chunks_exact(stride)
        .skip(top)
        .take(bottom - top)
        .flat_map(|row| row[left * 4..right * 4].as_chunks::<4>().0.iter().copied())
        .collect();
    let first = pixels.first().ok_or("Editor scene readback is empty")?;
    if pixels.iter().all(|pixel| pixel[..3] == first[..3]) {
        return Err("Editor scene readback is a flat color".into());
    }
    Ok(pixels)
}

enum SceneUpdate {
    Orbit,
    PointerOrbit,
    ReplaceView,
}

fn check_scene_update(
    editor: &mut HeadlessEditor,
    ui: &mut HostedSurface,
    gpu: &mut Gpu,
    size: [u32; 2],
    phase: &str,
    update: SceneUpdate,
) -> Result<FrameStats> {
    let viewport = editor.app.workspace.viewport;
    let pointer = PointerId::Mouse;
    let primary = PointerButton::Primary;
    let routed = matches!(update, SceneUpdate::PointerOrbit);
    let input = offscreen_input(ui.root, size);
    let start = center(ui, viewport);
    if routed {
        let down = PointerPhase::Down(primary).at(pointer, start);
        editor.dispatch_input(SCENE, ui, input, down)?;
        if ui.tree.pointer_capture(pointer).map(|owner| owner.target()) != Some(viewport) {
            return Err("Orbit did not capture the viewport pointer".into());
        }
    }
    let mut warm = false;
    for _ in 0..16 {
        let before = ui.draw_list().cache_key();
        let (stats, submission) = gpu.frame(editor, SCENE, ui, size)?;
        gpu.wait(submission)?;
        if ui.draw_list().cache_key() == before
            && stats.external_textures == SCENE_TEXTURES
            && stats.glyph_instances != 0
            && stats.instance_upload_bytes == 0
            && stats.atlas_upload_bytes == 0
            && stats.deferred_glyph_rasters == 0
        {
            warm = true;
            break;
        }
    }
    if !warm {
        return Err(format!(
            "{phase} did not settle with a retained draw list: {:?}",
            ui.frame_stats
        )
        .into());
    }

    let key = ui.draw_list().cache_key();
    let bounds = scene_bounds(ui)?;
    let before = gpu
        .reads_pixels
        .then(|| scene_pixels(gpu, bounds))
        .transpose()?;
    let workspace = &mut editor.app.workspace;
    let _old_scene = if matches!(update, SceneUpdate::ReplaceView) {
        workspace.gpu.take()
    } else {
        None
    };
    let end = [start[0] + 58.0, start[1] + 21.0];
    if routed {
        let yaw = workspace.camera.yaw;
        let movement = PointerPhase::Move([58.0, 21.0]).at(pointer, end);
        let (response, _) = editor.dispatch_input(SCENE, ui, input, movement)?;
        if !response.consumed
            || editor.app.workspace.camera.yaw == yaw
            || !editor.app.workspace.scene_dirty
        {
            return Err("Captured motion did not orbit and dirty the scene".into());
        }
    } else {
        workspace.camera.orbit(58.0, 21.0);
        workspace.scene_dirty = true;
    }
    let (stats, submission) = gpu.frame(editor, SCENE, ui, size)?;
    if ui.draw_list().cache_key() != key {
        return Err(format!("{phase} re-extracted the editor UI").into());
    }
    if stats.instance_upload_bytes != 0
        || stats.atlas_upload_bytes != 0
        || stats.external_textures != SCENE_TEXTURES
    {
        return Err(format!("{phase} did not reuse the prepared editor UI: {stats:?}").into());
    }
    gpu.wait(submission)?;
    if routed {
        editor.dispatch_input(SCENE, ui, input, PointerPhase::Up(primary).at(pointer, end))?;
        if ui.tree.pointer_capture(pointer).is_some() {
            return Err("Orbit retained capture after release".into());
        }
    }
    let pixel_result = if let Some(before) = before {
        let changed = before
            .iter()
            .zip(scene_pixels(gpu, bounds)?)
            .filter(|(old, new)| {
                old[..3]
                    .iter()
                    .zip(&new[..3])
                    .any(|(old, new)| old.abs_diff(*new) >= 8)
            })
            .count();
        if changed < 64 {
            return Err(format!("{phase} changed only {changed} scene pixels").into());
        }
        format!("{changed} changed scene pixels")
    } else {
        "NOOP command validation".into()
    };
    println!(
        "editor {phase}: {pixel_result}, ui_extractions=0, instance_upload_bytes={}, atlas_upload_bytes={}, layer_pass_count={}, filter_pass_count={}, backdrop_copy_bytes={}, peak_offscreen_attachment_bytes={}",
        stats.instance_upload_bytes,
        stats.atlas_upload_bytes,
        stats.layer_pass_count,
        stats.filter_pass_count,
        stats.backdrop_copy_bytes,
        stats.peak_offscreen_attachment_bytes,
    );
    Ok(stats)
}

fn check_scene_redraws(
    editor: &mut HeadlessEditor,
    ui: &mut HostedSurface,
    gpu: &mut Gpu,
) -> Result<()> {
    check_scene_update(editor, ui, gpu, SIZE, "scene orbit", SceneUpdate::Orbit)?;
    check_scene_update(
        editor,
        ui,
        gpu,
        SIZE,
        "captured pointer orbit",
        SceneUpdate::PointerOrbit,
    )?;
    let before = viewport_extent(editor, ui)?;
    check_scene_update(
        editor,
        ui,
        gpu,
        NARROW_SIZE,
        "resized scene orbit",
        SceneUpdate::Orbit,
    )?;
    if viewport_extent(editor, ui)? == before {
        return Err("Resizing the editor did not resize the 3D viewport".into());
    }

    let viewport = editor.app.workspace.viewport;
    let isolate = gpu.renderer.isolated_layer_target().is_some();
    if isolate {
        ui.tree
            .node_mut(viewport)?
            .edit_style(|style| style.isolation = Isolation::Isolate)?;
    }
    let stats = check_scene_update(
        editor,
        ui,
        gpu,
        NARROW_SIZE,
        "scene view replacement",
        SceneUpdate::ReplaceView,
    )?;
    if isolate && (stats.layer_pass_count == 0 || stats.peak_offscreen_attachment_bytes == 0) {
        return Err("The isolated editor viewport did not record its layer prepass".into());
    }
    Ok(())
}

fn benchmark(
    editor: &mut HeadlessEditor,
    ui: &mut HostedSurface,
    gpu: &mut Gpu,
    id: SurfaceId,
    enforce: bool,
) -> Result<()> {
    const WARMUP: usize = 16;
    const SAMPLES: usize = 120;
    let panel = if id == SCENE {
        editor.app.workspace.hierarchy.panel
    } else {
        editor.app.console.rows.panel
    };
    if id == SCENE {
        let midpoint = ui.tree.scroll_limit(panel).map(|limit| limit * 0.5);
        let _ = ui.tree.set_scroll_offset(panel, midpoint);
    }
    let mut submit = Vec::with_capacity(SAMPLES);
    let mut wait = Vec::with_capacity(SAMPLES);
    let mut draws = 0;
    let mut nodes = 0;
    for frame in 0..WARMUP + SAMPLES {
        let start = Instant::now();
        if id == SCENE {
            editor.app.workspace.camera.orbit(1.25, 0.25);
            editor.app.workspace.scene_dirty = true;
        }
        let bounds = ui
            .tree
            .bounds(panel)
            .ok_or("Missing benchmark scroll viewport")?;
        let point = [
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ];
        let direction = if frame % 32 < 16 { -1.0 } else { 1.0 };
        let before = ui.tree.scroll_offset(panel);
        let (response, _) = editor.dispatch(
            id,
            ui,
            PointerPhase::Wheel([0.0, direction * 26.0], Default::default())
                .at(PointerId::Mouse, point),
        )?;
        if !response.consumed || (id == SCENE && before == ui.tree.scroll_offset(panel)) {
            return Err(format!("Wheel did not scroll on benchmark frame {}", frame + 1).into());
        }
        let (stats, submission) = gpu.frame(editor, id, ui, SIZE)?;
        if id == SCENE && stats.external_textures != SCENE_TEXTURES {
            return Err("Scene texture is missing from the render pass".into());
        }
        let encoded = start.elapsed();
        gpu.wait(submission)?;
        if frame >= WARMUP {
            submit.push(encoded);
            wait.push(start.elapsed());
            draws = draws.max(stats.draw_calls);
            nodes = nodes.max(ui.tree.len());
        }
    }
    submit.sort_unstable();
    wait.sort_unstable();
    let p95 = SAMPLES * 95 / 100 - 1;
    let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
    println!(
        "surface {}: CPU submit p95 {:.3} ms, submit + GPU wait p95 {:.3} ms, max {draws} draws and {nodes} resident nodes",
        id.0,
        ms(submit[p95]),
        ms(wait[p95])
    );
    if enforce && id == SCENE && wait[p95] > Duration::from_micros(8_330) {
        return Err(format!("Scene exceeded 8.33 ms p95 ({:.3} ms)", ms(wait[p95])).into());
    }
    Ok(())
}

pub(super) fn capture_reel(dir: &std::path::Path) -> Result<()> {
    use std::fmt::Write as _;

    std::fs::create_dir_all(dir)?;
    let (mut editor, mut scene, _logs, _preview) = HeadlessEditor::new()?;
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let mut gpu = Gpu::new(&adapter)?;

    let mut delays = String::new();
    let mut index = 0usize;
    let mut snap = |editor: &mut HeadlessEditor,
                    scene: &mut HostedSurface,
                    gpu: &mut Gpu,
                    delay_ms: u32|
     -> Result<()> {
        let name = format!("f{index:03}.png");
        gpu.dump_frame(editor, SCENE, scene, SIZE, &dir.join(&name))?;
        let _ = writeln!(delays, "{name} {delay_ms}");
        index += 1;
        Ok(())
    };

    let panel = editor.app.workspace.hierarchy.panel;
    let wheel_at = |scene: &HostedSurface| -> Result<[f32; 2]> {
        let bounds = scene.tree.bounds(panel).ok_or("Missing hierarchy panel")?;
        Ok([
            bounds.x + bounds.width * 0.5,
            bounds.y + bounds.height * 0.5,
        ])
    };

    // Warm up layout & initial scene frame
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(16))?;

    // 1. Live 3D viewport orbit + outliner scrolling
    for step in 0..14 {
        editor.app.workspace.camera.orbit(3.2, 0.35);
        editor.app.workspace.scene_dirty = true;
        if step >= 3 {
            let pt = wheel_at(&scene)?;
            let _ = editor.dispatch(
                SCENE,
                &mut scene,
                PointerPhase::Wheel([0.0, -42.0], Default::default()).at(PointerId::Mouse, pt),
            )?;
        }
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(40))?;
        snap(&mut editor, &mut scene, &mut gpu, 70)?;
    }

    // 2. Open OKHSL Color Picker popover while 3D viewport stays live
    let trigger = super::color_trigger(&scene)?;
    click(&mut editor, SCENE, &mut scene, trigger)?;
    for step in 0..10 {
        editor.app.workspace.camera.orbit(2.4, -0.25);
        editor.app.workspace.scene_dirty = true;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(45))?;
        snap(
            &mut editor,
            &mut scene,
            &mut gpu,
            if step == 9 { 180 } else { 85 },
        )?;
    }
    key(
        &mut editor,
        SCENE,
        &mut scene,
        KeyCode::Escape,
        Modifiers::default(),
    )?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(120))?;

    // 3. Open Command Palette + filter query matching live commands
    keyed_click(&mut editor, SCENE, &mut scene, "palette-open")?;
    for step in 0..10 {
        if step == 3 {
            let _ = editor.dispatch(SCENE, &mut scene, InputEvent::TextCommit("cam".into()))?;
        }
        editor.app.workspace.camera.orbit(1.8, 0.15);
        editor.app.workspace.scene_dirty = true;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(50))?;
        snap(
            &mut editor,
            &mut scene,
            &mut gpu,
            if step == 9 { 200 } else { 90 },
        )?;
    }
    key(
        &mut editor,
        SCENE,
        &mut scene,
        KeyCode::Escape,
        Modifiers::default(),
    )?;
    editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(120))?;

    // 4. Smooth return orbit & scroll back up
    for _ in 0..10 {
        editor.app.workspace.camera.orbit(3.0, -0.2);
        editor.app.workspace.scene_dirty = true;
        let pt = wheel_at(&scene)?;
        let _ = editor.dispatch(
            SCENE,
            &mut scene,
            PointerPhase::Wheel([0.0, 48.0], Default::default()).at(PointerId::Mouse, pt),
        )?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(40))?;
        snap(&mut editor, &mut scene, &mut gpu, 75)?;
    }

    std::fs::write(dir.join("delays.txt"), delays)?;
    println!("Captured {index} editor reel frames to {}", dir.display());
    Ok(())
}

type PanelSurfaces = std::collections::BTreeMap<SurfaceId, Box<HostedSurface>>;

impl HeadlessEditor {
    fn open_panels(
        &mut self,
        scene: &mut HostedSurface,
        snapshot: Option<&[u8]>,
    ) -> Result<PanelSurfaces> {
        let workspace = &mut self.app.workspace;
        let mut layout = Box::new(super::docking::DockWorkspace::open(
            snapshot,
            &workspace.panels,
        )?);
        let panels = layout.mount(workspace, scene, &mut self.text)?;
        self.app.layout = Some(layout);
        let mut surfaces = PanelSurfaces::from_iter(panels);
        for (&id, ui) in &mut surfaces {
            self.frame(id, ui, [452, 840], Duration::ZERO)?;
        }
        Ok(surfaces)
    }
}

pub(super) fn capture_workbench(dir: &std::path::Path, without_plugins: bool) -> Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let info = adapter.get_info();
    println!(
        "Workbench: {} ({:?}, {:?})",
        info.name, info.backend, info.device_type
    );
    let mut gpu = Gpu::new(&adapter)?;
    let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
    if !without_plugins {
        super::plugins::register(&mut editor.app.workspace.panels)?;
    }
    let mut surfaces = editor.open_panels(&mut scene, None)?;
    let settle = Duration::from_millis(200);
    editor.frame(SCENE, &mut scene, SIZE, settle)?;
    gpu.dump_frame(
        &mut editor,
        SCENE,
        &mut scene,
        SIZE,
        &dir.join("editor-scene.png"),
    )?;
    editor
        .app
        .workspace
        .activate(&mut scene, fret_inspector::DocumentId(2))?;
    let [width, height] = [452, 840];
    let mut halves = Vec::new();
    for key in [super::panels::PINNED, super::panels::ACTIVE] {
        let id = editor
            .app
            .workspace
            .panels
            .id(key)
            .ok_or("Inspector missing")?;
        let ui = surfaces.get_mut(&id).unwrap();
        editor.frame(id, ui, [width, height], settle)?;
        let (_, submission) = gpu.frame(&mut editor, id, ui, [width, height])?;
        gpu.wait(submission)?;
        halves.push(gpu.pixels()?);
    }
    // Compose the two independently rendered surfaces at their native pixel scale.
    let stride = width as usize * 4;
    let mut pixels = Vec::new();
    for (left, right) in halves[0]
        .chunks_exact(stride)
        .zip(halves[1].chunks_exact(stride))
    {
        pixels.extend_from_slice(left);
        pixels.extend_from_slice(&[18, 18, 18, 255].repeat(4));
        pixels.extend_from_slice(right);
    }
    Gpu::write_png(
        &dir.join("editor-multi-inspector.png"),
        [width * 2 + 4, height],
        &pixels,
    )?;
    let id = editor
        .app
        .workspace
        .panels
        .id(super::plugins::asset_dependencies::KEY)
        .ok_or("Missing plugin")?;
    let ui = surfaces.get_mut(&id).unwrap();
    editor.frame(id, ui, [504, 320], settle)?;
    gpu.dump_frame(
        &mut editor,
        id,
        ui,
        [504, 320],
        &dir.join("editor-plugin-asset-deps.png"),
    )?;
    let narrow = [260, 850];
    editor.scaled_frame(id, ui, narrow, 2., 1.)?;
    gpu.dump_frame(
        &mut editor,
        id,
        ui,
        narrow,
        &dir.join("editor-plugin-asset-deps-narrow-2x.png"),
    )?;
    let mut modifiers = ui.tree.shortcut_platform().primary_modifiers();
    modifiers.shift = true;
    key(
        &mut editor,
        id,
        ui,
        KeyCode::Character("p".into()),
        modifiers,
    )?;
    editor.frame(SCENE, &mut scene, SIZE, settle)?;
    editor.frame(SCENE, &mut scene, SIZE, settle)?;
    gpu.dump_frame(
        &mut editor,
        SCENE,
        &mut scene,
        SIZE,
        &dir.join("editor-command-palette.png"),
    )
}

pub(super) fn run(enforce_budget: bool, dump_dir: Option<std::path::PathBuf>) -> Result<()> {
    let instance = wgpu::Instance::default();
    let adapter = pollster::block_on(instance.request_adapter(&Default::default()))?;
    let info = adapter.get_info();
    println!(
        "editor offscreen: {} ({:?}, {:?})",
        info.name, info.backend, info.device_type
    );
    let mut gpu = Gpu::new(&adapter)?;
    if let Some(dir) = dump_dir {
        let (mut editor, mut scene, mut logs, mut preview) = HeadlessEditor::new()?;
        for (id, part) in [
            (0, "outline-layer"),
            (1, "outline-eye"),
            (2, "outline-lock"),
        ] {
            let row = editor
                .app
                .workspace
                .hierarchy
                .row(id)
                .ok_or("Missing sample row")?;
            let button = scene
                .tree
                .find_by_key(row, part)
                .ok_or("Missing sample action")?;
            click(&mut editor, SCENE, &mut scene, button)?;
        }
        let _ = scene
            .tree
            .set_focus_in(scene.root, editor.app.workspace.hierarchy.outline);
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        gpu.dump_frame(
            &mut editor,
            SCENE,
            &mut scene,
            SIZE,
            &dir.join("editor-scene.png"),
        )?;
        let console_size = [960, 900];
        editor.app.console.clear(&mut logs);
        for _ in 0..10 {
            editor.app.console.append(&mut logs);
        }
        editor.scaled_frame(CONSOLE, &mut logs, console_size, 2., 1.)?;
        let pool = &mut editor.app.console.rows.pool;
        let warning = 0;
        let slot = pool.slot_token(&warning).ok_or("Missing visible warning")?;
        for (field, text) in [
            (
                "message",
                "Asset upload retried after the preview renderer released its staging buffer",
            ),
            (
                "detail",
                "Recovered from the staging cache. The mesh and its material bindings are available in the preview again.",
            ),
        ] {
            let path = pool
                .row_path(&warning, field)
                .ok_or("Missing diagnostic field")?;
            if !pool.set_guarded(&logs.tree, &mut logs.store, slot, path, text.into()) {
                return Err("Could not stage wrapped diagnostic".into());
            }
        }
        editor.scaled_frame(CONSOLE, &mut logs, console_size, 2., 1.)?;
        gpu.dump_frame(
            &mut editor,
            CONSOLE,
            &mut logs,
            console_size,
            &dir.join("editor-console.png"),
        )?;
        let preview_size = [432, 400];
        let trigger = editor.app.preview.trigger;
        click(&mut editor, PREVIEW, &mut preview, trigger)?;
        editor.frame(
            PREVIEW,
            &mut preview,
            preview_size,
            Duration::from_millis(200),
        )?;
        key(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Arrow(fret_core::NavDirection::Down),
            Default::default(),
        )?;
        editor.frame(
            PREVIEW,
            &mut preview,
            preview_size,
            Duration::from_millis(200),
        )?;
        gpu.dump_frame(
            &mut editor,
            PREVIEW,
            &mut preview,
            preview_size,
            &dir.join("editor-preview.png"),
        )?;
        editor.app.theme = "light";
        editor.frame(
            PREVIEW,
            &mut preview,
            preview_size,
            Duration::from_millis(200),
        )?;
        gpu.dump_frame(
            &mut editor,
            PREVIEW,
            &mut preview,
            preview_size,
            &dir.join("editor-preview-light.png"),
        )?;
        editor.app.theme = "dark";
        key(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Escape,
            Default::default(),
        )?;
        key(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Escape,
            Default::default(),
        )?;
        editor.frame(
            PREVIEW,
            &mut preview,
            preview_size,
            Duration::from_millis(200),
        )?;
        editor.choose_stage(&mut preview)?;
        let stage = editor
            .app
            .edit_catalog(|catalog| catalog.remove(super::studio::STAGE))
            .ok_or("Missing Stage fixture")?;
        gpu.dump_frame(
            &mut editor,
            PREVIEW,
            &mut preview,
            preview_size,
            &dir.join("editor-preview-missing.png"),
        )?;
        editor.app.edit_catalog(|catalog| catalog.insert(stage))?;
        editor
            .app
            .workspace
            .document
            .replay(super::HistoryDirection::Undo)?;
        editor.interactive_snapshots(&mut scene, |editor, scene, size, name| {
            gpu.dump_frame(editor, SCENE, scene, size, &dir.join(format!("{name}.png")))
        })?;
        let large = [1920, 1200];
        editor.scaled_frame(SCENE, &mut scene, large, 2., 1.)?;
        let (_, submission) = gpu.frame(&mut editor, SCENE, &mut scene, large)?;
        gpu.wait(submission)?;
        let workspace = gpu.pixels()?;
        let inspector_x = scene
            .tree
            .visual_bounds(find(&scene, "inspector_fields")?)
            .ok_or("Missing inspector bounds")?
            .x
            .round() as u32;
        let large_preview = [640, large[1]];
        editor.scaled_frame(PREVIEW, &mut preview, large_preview, 2., 1.)?;
        click(&mut editor, PREVIEW, &mut preview, trigger)?;
        editor.scaled_frame(PREVIEW, &mut preview, large_preview, 2., 1.)?;
        let (_, submission) = gpu.frame(&mut editor, PREVIEW, &mut preview, large_preview)?;
        gpu.wait(submission)?;
        // Keep the two independently rendered surfaces at their native pixel scale.
        let size = [large[0] - inspector_x + large_preview[0], large[1]];
        let mut panels = Vec::with_capacity((size[0] * size[1] * 4) as usize);
        for (row, preview_row) in workspace
            .chunks_exact(large[0] as usize * 4)
            .zip(gpu.pixels()?.chunks_exact(large_preview[0] as usize * 4))
        {
            panels.extend_from_slice(&row[inspector_x as usize * 4..]);
            panels.extend_from_slice(preview_row);
        }
        Gpu::write_png(&dir.join("editor-inspector-2x.png"), size, &panels)?;
    }
    let (mut editor, mut scene, mut logs, _) = HeadlessEditor::new()?;
    let enforce = enforce_budget || !cfg!(debug_assertions);
    benchmark(&mut editor, &mut scene, &mut gpu, SCENE, enforce)?;
    benchmark(&mut editor, &mut logs, &mut gpu, CONSOLE, false)?;
    check_scene_redraws(&mut editor, &mut scene, &mut gpu)?;
    println!(
        "{}",
        if enforce {
            "EDITOR_HEADLESS_OK"
        } else {
            "EDITOR_HEADLESS_SMOKE_OK"
        }
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    include!("workbench_tests.rs");
    use super::super::{
        PRIMARY, Smoke, SmokeMode, SmokeRun, config, docking, model, studio::STAGE,
    };
    use super::*;
    use dockspace::{
        CloseDecision as DockCloseDecision, CloseOutcome, CloseScope, Dockspace, DragModifiers,
        DragSource, DropZone, ExternalKey, LayoutDirection, LogicalPoint, LogicalRect, TabKey,
    };
    use fret_base::RowKey;
    use fret_core::{NavDirection, PseudoState, input::PhysicalSequenceId, layout::Direction};
    use fret_data::{
        UiReflect,
        i18n::{L10nRequest, Localizer, PseudoLocalizer},
    };
    use fret_dockspace::{
        DockChromeState, DockInputController, PointerClearance, SolvedSurface, StaticMetrics,
        TabLabelMeasurer, TabTextNodes,
    };
    use fret_host::{CloseDecision, CloseReason, session::HostSession};
    use fret_inspector::TargetId;

    #[test]
    fn editor_modules_pass_craft_lints() -> Result<()> {
        let studio = include_str!("../../../../registries/fret-ui-studio/fret.toml");
        let denied: Vec<_> = studio
            .split_once("[lints]")
            .unwrap()
            .1
            .lines()
            .filter_map(|line| line.trim().strip_suffix(" = \"deny\""))
            .collect();
        assert_eq!(denied.len(), 25);
        assert_eq!(denied, super::super::CRAFT_LINTS);
        use super::super::{CONTROL_TAGS, compile_module, inspector, load_editor_sources};
        let sources = load_editor_sources()?;
        let tags = [CONTROL_TAGS, &[fret_grid::DATA_GRID_TAG]].concat();
        let mut warnings = Vec::new();
        for module in [
            sources.workbench.compile(&tags)?,
            super::super::plugins::asset_dependencies::registration()
                .blueprint()?
                .compile(CONTROL_TAGS)?,
            sources.outliner,
            inspector::compile_skin(sources.inspector)?,
            inspector::compile_skin(sources.preview)?,
            compile_module(
                "asset_tile.fret",
                &[("asset_tile.fret", include_str!("asset_tile.fret"))],
                CONTROL_TAGS,
            )?
            .compile(CONTROL_TAGS)?,
            compile_module(
                "console_row.fret",
                &[("console_row.fret", include_str!("console_row.fret"))],
                CONTROL_TAGS,
            )?
            .compile(CONTROL_TAGS)?,
        ] {
            for warning in module.type_graph().warnings() {
                if warning
                    .uri
                    .as_deref()
                    .is_none_or(|uri| !uri.contains("registries/"))
                {
                    warnings.push(format!("{} {}", warning.location(), warning.message));
                }
            }
        }
        assert!(warnings.is_empty(), "{warnings:#?}");
        Ok(())
    }

    #[test]
    fn command_palette_viewport_fits_whole_results() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        open_palette(&mut editor, &mut scene)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        let results = super::super::palette::control(&scene)
            .unwrap()
            .part(fret_base::PartId("results"))
            .unwrap();
        let whole_visible_count = |ui: &HostedSurface| {
            let view = ui.tree.visual_bounds(results).unwrap();
            let mut count = 0;
            // The scrollbar portal is also a child, but only options are results.
            for binding in super::super::palette::control(ui).unwrap().parts() {
                if binding.owner().part() != fret_base::PartId("option") {
                    continue;
                }
                let node = binding.node();
                if let Some(bounds) = ui.tree.visual_bounds(node)
                    && let Some(visible) = view.intersection(bounds)
                {
                    assert!(
                        (visible.height - bounds.height).abs() < 0.1,
                        "{view:?}, {bounds:?} {:?}",
                        ui.tree.style(results).unwrap().h
                    );
                    count += 1;
                }
            }
            count
        };
        let count = whole_visible_count(&scene);
        assert!(count >= 6);
        let original = scene.tree.style(results).unwrap().h;
        editor.scaled_frame(SCENE, &mut scene, SIZE, 2.0, 1.0)?;
        assert!(whole_visible_count(&scene) < count);
        editor.scaled_frame(SCENE, &mut scene, SIZE, 1.75, 1.0)?;
        assert!(whole_visible_count(&scene) < count);
        assert_ne!(scene.tree.style(results).unwrap().h, original);
        editor.scaled_frame(SCENE, &mut scene, SIZE, 1.0, 1.0)?;
        assert_eq!(scene.tree.style(results).unwrap().h, original);
        assert_eq!(whole_visible_count(&scene), count);
        Ok(())
    }

    fn dispatch_key_down(
        editor: &mut HeadlessEditor,
        id: SurfaceId,
        ui: &mut HostedSurface,
        key: KeyCode,
        modifiers: Modifiers,
    ) -> Result<()> {
        let size = if id == PREVIEW { [432, 400] } else { SIZE };
        let input = frame_input(ui.root, size);
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(key, modifiers),
            repeat: false,
        };
        let (response, _) = editor.dispatch_input(id, ui, input, event)?;
        assert!(!response.suppressed);
        Ok(())
    }

    fn dispatch_click(
        editor: &mut HeadlessEditor,
        id: SurfaceId,
        ui: &mut HostedSurface,
        node: NodeId,
    ) -> Result<()> {
        let size = if id == PREVIEW { [432, 400] } else { SIZE };
        let input = frame_input(ui.root, size);
        let p = center(ui, node);
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            let (response, _) =
                editor.dispatch_input(id, ui, input, phase.at(PointerId::Mouse, p))?;
            assert!(!response.suppressed);
        }
        Ok(())
    }

    #[test]
    fn d01_delete_preview_undo_redo_without_scene_publication_between_inputs() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, label)?;
        dispatch_key_down(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Delete,
            Modifiers::default(),
        )?;
        assert!(!editor.app.workspace.document.targets.objects[0].alive);
        for (letter, alive, cursor) in [("z", true, 0), ("y", false, 1)] {
            dispatch_key_down(
                &mut editor,
                PREVIEW,
                &mut preview,
                KeyCode::Character(letter.into()),
                primary(),
            )?;
            assert_eq!(
                editor.app.workspace.document.targets.objects[0].alive,
                alive
            );
            assert_eq!(editor.app.workspace.document.history.cursor(), cursor);
        }
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn d01_toolbar_undo_then_preview_redo_without_scene_frame() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        editor.app.workspace.document.toggle_visibility(0)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let tools = labelled(&scene, "Viewport tools")?;
        let undo = scene
            .tree
            .node_ids()
            .find(|&node| {
                scene
                    .tree
                    .semantic_node(node)
                    .and_then(|s| s.label)
                    .as_deref()
                    == Some("Undo")
                    && std::iter::successors(scene.tree.parent(node), |&n| scene.tree.parent(n))
                        .any(|n| n == tools)
            })
            .ok_or("Missing toolbar Undo button")?;
        dispatch_click(&mut editor, SCENE, &mut scene, undo)?;
        assert!(editor.app.workspace.document.targets.objects[0].visible);
        assert_eq!(editor.app.workspace.document.history.redo_len(), 1);
        dispatch_key_down(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Character("y".into()),
            primary(),
        )?;
        assert!(!editor.app.workspace.document.targets.objects[0].visible);
        Ok(())
    }

    #[test]
    fn d01_preview_mouse_pick_then_scene_undo_without_preview_frame() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        let trigger = editor.app.preview.trigger;
        click(&mut editor, PREVIEW, &mut preview, trigger)?;
        editor.frame(
            PREVIEW,
            &mut preview,
            [432, 400],
            Duration::from_millis(200),
        )?;
        let row = editor
            .app
            .preview
            .picker
            .result_row(&preview.tree, STAGE)
            .unwrap();
        dispatch_click(&mut editor, PREVIEW, &mut preview, row)?;
        assert_eq!(editor.app.workspace.document.targets.preview.mesh, "stage");
        assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
        dispatch_key_down(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character("z".into()),
            primary(),
        )?;
        assert!(
            editor
                .app
                .workspace
                .document
                .targets
                .preview
                .mesh
                .is_empty()
        );
        editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
        assert_eq!(editor.app.workspace.document.history.redo_len(), 1);
        Ok(())
    }

    #[test]
    fn active_only_navigation_dirties_the_viewport() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let workspace = &mut editor.app.workspace;
        let outline = workspace.hierarchy.outline;
        let id = workspace.hierarchy.controls().control(outline).unwrap();
        workspace.scene_dirty = false;
        assert!(workspace.hierarchy.controls().focus_tree_item_by_key(
            &mut scene.tree,
            scene.root,
            id,
            &RowKey::Uint(10),
            fret_core::SeatId::PRIMARY
        ));
        workspace.hierarchy.prepare(&mut scene, Duration::ZERO)?;
        workspace.sync_outliner_selection(&mut scene)?;
        assert_eq!(workspace.active, 10);
        assert_eq!(workspace.selected, [TargetId(0)]);
        assert!(workspace.scene_dirty);
        Ok(())
    }

    #[test]
    fn d02_context_delete_preserves_other_selection_and_undo_restores_fold() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        let fold = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(1), "trigger")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, fold)?;
        let a = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, a)?;
        editor.open_outliner_context(&mut scene, 1)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(150))?;
        let delete = labelled(&scene, "Delete")?;
        dispatch_click(&mut editor, SCENE, &mut scene, delete)?;
        let workspace = &editor.app.workspace;
        assert!(!workspace.document.targets.objects[1].alive);
        assert_eq!(workspace.selected, [TargetId(0)]);
        assert_eq!(workspace.inspector.targets(), [TargetId(0)]);
        assert!(
            scene
                .tree
                .pseudo_state(workspace.hierarchy.row(0).unwrap())
                .contains(PseudoState::SELECTED)
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        assert!(editor.app.workspace.hierarchy.row(1).is_none());
        dispatch_key_down(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Character("z".into()),
            primary(),
        )?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let hierarchy = &editor.app.workspace.hierarchy;
        assert!(
            !hierarchy
                .view()
                .row(&RowKey::Uint(1).focus_key())
                .unwrap()
                .expanded()
        );
        assert!(hierarchy.row(2).is_none());
        Ok(())
    }

    #[test]
    fn locked_outliner_row_rejects_rename_delete_layer_and_drop() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(1), "label")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, label)?;
        editor.app.workspace.document.toggle_lock(1)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        for code in [KeyCode::Function(2), KeyCode::Delete] {
            key(&mut editor, SCENE, &mut scene, code, Modifiers::default())?;
            assert_eq!(
                scene.tree.focused(),
                Some(editor.app.workspace.hierarchy.outline)
            );
            assert_eq!(
                super::super::get_str(&scene.store, "editor.status"),
                Some("Object is locked or unavailable")
            );
        }
        let doc = &mut editor.app.workspace.document;
        assert!(!doc.rename(1, "Rejected")?);
        assert!(!doc.delete(&[1, 8])?);
        assert_eq!(doc.next_layer(1)?, None);
        assert!(!doc.reparent(&[1], 8, model::hierarchy::Destination::Inside)?);
        assert!(!doc.reparent(&[8], 1, model::hierarchy::Destination::Inside)?);
        assert!(!doc.reparent(&[8], 2, model::hierarchy::Destination::Before)?);
        assert_eq!(doc.history.undo_len(), 1);
        let row = editor.app.workspace.hierarchy.row(1).unwrap();
        let layer = scene.tree.find_by_key(row, "outline-layer").unwrap();
        assert!(
            scene
                .tree
                .pseudo_state(layer)
                .contains(PseudoState::DISABLED)
        );
        editor.open_outliner_context(&mut scene, 1)?;
        let items = scene
            .store
            .get(scene.store.find_path("editor.context_items").unwrap())
            .unwrap()
            .as_list()
            .unwrap();
        for label in ["Rename", "Delete"] {
            let entry = items
                .iter()
                .filter_map(|item| item.as_object())
                .find(|row| row.get("label").and_then(|v| v.as_str()) == Some(label))
                .unwrap();
            assert_eq!(entry["disabled"].as_bool(), Some(true));
        }
        Ok(())
    }

    fn cross_panel_order(scene_first: bool) -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .ok_or("Missing sector")?;
        click(&mut editor, SCENE, &mut scene, label)?;
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Delete,
            Modifiers::default(),
        )?;
        assert!(!editor.app.workspace.document.targets.objects[0].alive);
        key(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Character("z".into()),
            primary(),
        )?;
        assert!(editor.app.workspace.document.targets.objects[0].alive);
        assert_eq!(editor.app.workspace.document.history.redo_len(), 1);
        let mouse = |editor: &mut HeadlessEditor, scene: &mut HostedSurface| {
            point(
                editor,
                SCENE,
                scene,
                PointerPhase::Move([1.0, 0.0]),
                [120.0, 75.0],
            )
        };
        if scene_first {
            mouse(&mut editor, &mut scene)?;
        }
        editor.choose_stage(&mut preview)?;
        if !scene_first {
            mouse(&mut editor, &mut scene)?;
        }
        let workspace = &editor.app.workspace;
        assert!(workspace.document.targets.objects[0].alive);
        assert_eq!(workspace.document.targets.preview.mesh, "stage");
        assert_eq!(workspace.document.history.redo_len(), 0);
        assert_eq!(
            workspace
                .hierarchy
                .view()
                .row(&RowKey::Uint(0).focus_key())
                .unwrap()
                .label(),
            "Sector 0001"
        );
        Ok(())
    }

    #[test]
    fn d01_preview_undo_then_assign_before_scene_mouse_move() -> Result<()> {
        cross_panel_order(false)
    }
    #[test]
    fn d01_preview_undo_then_scene_mouse_move_before_assign() -> Result<()> {
        cross_panel_order(true)
    }

    #[test]
    fn t01_outliner_text_tracks_depth_and_accessories_stay_aligned() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let hierarchy = &editor.app.workspace.hierarchy;
        let x = |id, key: &str| -> Result<f32> {
            let row = hierarchy.row(id).ok_or("Missing row")?;
            let node = scene.tree.find_by_key(row, key).ok_or("Missing part")?;
            Ok(scene.tree.visual_bounds(node).ok_or("Missing geometry")?.x)
        };
        let origin = x(0, "outline-label")?;
        assert!((origin - 16.0).abs() < 1.1);
        for (id, depth) in [0, 1, 2, 3, 3, 2, 3, 3, 1, 2].into_iter().enumerate() {
            assert!(
                (x(id, "outline-label")? - origin - depth as f32 * 12.0).abs() < 1.1,
                "row {id}"
            );
            for key in ["outline-eye", "outline-lock", "outline-layer"] {
                assert!((x(id, key)? - x(0, key)?).abs() < 1.1, "row {id}, {key}");
            }
        }
        let fold = scene
            .tree
            .find_by_key(hierarchy.row(0).unwrap(), "outline-fold")
            .unwrap();
        click(&mut editor, SCENE, &mut scene, fold)?;
        assert!(editor.app.workspace.hierarchy.row(1).is_none());
        click(&mut editor, SCENE, &mut scene, fold)?;
        assert!(editor.app.workspace.hierarchy.row(1).is_some());
        for scale in [1.25, 1.5, 2.0] {
            let size = [2400, 1500];
            editor.scaled_frame(SCENE, &mut scene, size, 1.0, scale)?;
            let hierarchy = &editor.app.workspace.hierarchy;
            let label = scene
                .tree
                .find_by_key(hierarchy.row(1).unwrap(), "outline-label")
                .unwrap();
            let expected = scene.tree.visual_bounds(label).unwrap().x;
            let height = scene.tree.bounds(hierarchy.row(0).unwrap()).unwrap().height;
            let _ = scene
                .tree
                .set_scroll_offset(hierarchy.panel, [0.0, height * 2.1]);
            editor.scaled_frame(SCENE, &mut scene, size, 1.0, scale)?;
            let sticky = editor
                .app
                .workspace
                .hierarchy
                .view()
                .sticky_parent()
                .expect("sticky parent");
            assert_eq!(sticky.depth(), 1);
            let actual = scene
                .tree
                .visual_bounds(find(&scene, "sticky-label")?)
                .unwrap()
                .x;
            assert!(
                (actual - expected).abs() < 1.1,
                "{scale}: {actual} vs {expected}"
            );
        }
        Ok(())
    }

    #[test]
    fn d02_scene_mount_reads_current_document_and_catches_up_after_replay() -> Result<()> {
        let mut document = model::Document::default();
        let id = document.create(None, 0, "Root")?;
        document.rename(id, "New parent")?;
        document.reparent(&[1], id, model::hierarchy::Destination::Inside)?;
        document.delete(&[0])?;
        let sources = super::super::load_editor_sources()?;
        let mut text = super::super::editor_fonts(false);
        let (mut workspace, mut ui) = super::super::Workspace::mount(
            sources.workbench,
            sources.outliner,
            sources.inspector,
            document,
            &mut text,
        )?;
        assert_eq!(workspace.selected, [TargetId(id as u64)]);
        let view = workspace.hierarchy.view();
        let parent = RowKey::Uint(id as u64);
        assert_eq!(view.row(&parent.focus_key()).unwrap().label(), "New parent");
        assert_eq!(
            view.row(&RowKey::Uint(1).focus_key()).unwrap().parent(),
            Some(&parent.focus_key())
        );
        assert!(view.row(&RowKey::Uint(0).focus_key()).is_none());
        for _ in 0..3 {
            assert!(
                workspace
                    .document
                    .replay(super::super::HistoryDirection::Undo)?
            );
        }
        workspace.sync_document(&mut ui)?;
        let view = workspace.hierarchy.view();
        assert_eq!(
            view.row(&RowKey::Uint(id as u64).focus_key())
                .unwrap()
                .label(),
            "Root"
        );
        assert_eq!(
            view.row(&RowKey::Uint(1).focus_key()).unwrap().parent(),
            Some(&RowKey::Uint(0).focus_key())
        );
        Ok(())
    }

    #[test]
    fn a01_catalog_removal_preserves_reference_and_relinks_on_insert() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        editor.choose_stage(&mut preview)?;
        let stage = editor
            .app
            .edit_catalog(|catalog| catalog.remove(STAGE))
            .unwrap();
        for (present, status) in [(false, "Missing: stage"), (true, "Stage")] {
            if present {
                editor
                    .app
                    .edit_catalog(|catalog| catalog.insert(stage.clone()))?;
            }
            editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            let workspace = &editor.app.workspace;
            assert_eq!(workspace.document.targets.preview.mesh, "stage");
            assert_eq!(
                super::super::get_str(&preview.store, "editor.preview_status"),
                Some(status)
            );
            assert_eq!(
                workspace
                    .assets
                    .grid
                    .cell_of(&RowKey::Uint(STAGE.0))
                    .is_some(),
                present
            );
            assert_eq!(workspace.document.history.undo_len(), 1);
            assert_eq!(
                preview
                    .tree
                    .node_ids()
                    .any(|n| preview.tree.eligibility(n).is_painted()
                        && preview
                            .tree
                            .text_content(n)
                            .is_some_and(|t| t.as_str() == "Missing")),
                !present
            );
        }
        Ok(())
    }

    #[test]
    fn a01_same_length_replacement_updates_type_and_relinks_without_editing() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        editor.choose_stage(&mut preview)?;
        let mut stage = editor
            .app
            .edit_catalog(|catalog| catalog.remove(STAGE))
            .unwrap();
        for (kind, name, status, field_status) in [
            ("Texture", "Backdrop", "Incompatible: stage", "incompatible"),
            ("Mesh", "New stage", "New stage", "resolved"),
        ] {
            stage.asset_type = kind.into();
            stage.name = name.into();
            editor
                .app
                .edit_catalog(|catalog| catalog.insert(stage.clone()))?;
            editor.frame(PREVIEW, &mut preview, [432, 400], Duration::ZERO)?;
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            assert_eq!(
                super::super::get_str(&preview.store, "editor.preview_status"),
                Some(status)
            );
            let [_, skin] = editor.app.preview.mounts();
            let inventory = skin
                .get_local(&preview.store, skin.root_instance(), "inventory")
                .unwrap()
                .as_object()
                .unwrap();
            assert_eq!(inventory["status"].as_str(), Some(field_status));
            assert_eq!(inventory["reference"].as_str(), Some("stage"));
            assert!(labelled(&scene, name).is_ok());
            assert_eq!(editor.app.workspace.document.targets.preview.mesh, "stage");
            assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
            editor
                .app
                .edit_catalog(|catalog| catalog.remove(STAGE))
                .unwrap();
        }
        Ok(())
    }

    #[test]
    fn a02_inventory_retains_survivors_and_retires_cursor_without_geometry() -> Result<()> {
        use fret_core::{UiValue, layout::Overflow};
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let stage = labelled(&scene, "Stage")?;
        click(&mut editor, SCENE, &mut scene, stage)?;
        scene.tree.set_input_modifiers(primary());
        let optics = labelled(&scene, "Optics")?;
        click(&mut editor, SCENE, &mut scene, optics)?;
        let workspace = &mut editor.app.workspace;
        let assets = &mut workspace.assets;
        assert_eq!(assets.grid.selected().len(), 2);
        let active = scene.store.find_path("editor.active_asset").unwrap();
        assert_eq!(
            scene.store.get(active),
            Some(&UiValue::U64(super::super::studio::OPTICS.0))
        );
        scene.tree.node_mut(assets.view)?.edit_style(|style| {
            style.overflow_x = Overflow::Clip;
            style.overflow_y = Overflow::Clip;
        })?;
        assert!(scene.tree.scroll_viewport_rect(assets.view).is_none());
        editor
            .app
            .edit_catalog(|catalog| catalog.remove(super::super::studio::OPTICS))
            .unwrap();
        let workspace = &mut editor.app.workspace;
        let assets = &mut workspace.assets;
        workspace.studio.sync_catalog(&mut scene.store);
        assets.sync(
            &mut scene.tree,
            &mut scene.store,
            &mut scene.controls,
            &workspace.mount,
        )?;
        assert_eq!(
            assets.selection_value(),
            UiValue::List([STAGE.0.into()].into())
        );
        assert_eq!(
            scene
                .store
                .get(scene.store.find_path("editor.grid_selection").unwrap()),
            Some(&assets.selection_value())
        );
        assert!(assets.grid.selection_cursor().is_none());
        assert_eq!(scene.store.get(active), Some(&UiValue::Null));
        Ok(())
    }

    #[test]
    fn a02_replacement_clears_removed_selection_and_active_key() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let stage = labelled(&scene, "Stage")?;
        click(&mut editor, SCENE, &mut scene, stage)?;
        let active = scene.store.find_path("editor.active_asset").unwrap();
        assert_eq!(
            scene.store.get(active),
            Some(&fret_core::UiValue::U64(STAGE.0))
        );
        assert!(
            editor
                .app
                .workspace
                .assets
                .grid
                .selected()
                .contains(&RowKey::Uint(STAGE.0))
        );
        super::super::set_value(
            &mut scene.store,
            "editor.asset_inventory",
            asset_inventory("Replacement"),
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert!(editor.app.workspace.assets.grid.selected().is_empty());
        assert_eq!(scene.store.get(active), Some(&fret_core::UiValue::Null));
        assert!(
            scene
                .store
                .get(scene.store.find_path("editor.grid_selection").unwrap())
                .unwrap()
                .as_list()
                .unwrap()
                .is_empty()
        );
        Ok(())
    }

    #[test]
    fn c01_empty_gradient_history_routes_undo_to_document() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        assert!(editor.app.workspace.document.toggle_visibility(0)?);
        let gradient = find(&scene, "gradient-ramp")?;
        assert!(scene.tree.set_focus_in(scene.root, gradient));
        dispatch_key_down(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character("z".into()),
            primary(),
        )?;
        assert_eq!(editor.app.workspace.document.history.redo_len(), 1);
        assert!(editor.app.workspace.document.targets.objects[0].visible);
        Ok(())
    }

    #[test]
    fn c01_curve_commits_block_exit_and_undo_from_each_panel() -> Result<()> {
        use fret_canvas::TangentMode;
        let (mut editor, mut scene, mut console, mut preview) = HeadlessEditor::new()?;
        let plot = find(&scene, "curve-plot")?;
        for source in [PREVIEW, SCENE, CONSOLE] {
            if scene.tree.focused() != Some(plot) {
                assert!(scene.tree.set_focus_in(scene.root, plot));
            }
            assert_eq!(
                editor.app.workspace.document.curve.keys()[1].mode,
                TangentMode::Auto
            );
            key(
                &mut editor,
                SCENE,
                &mut scene,
                KeyCode::Character("m".into()),
                Modifiers::default(),
            )?;
            let doc = &editor.app.workspace.document;
            assert_eq!(doc.curve.keys()[1].mode, TangentMode::Linked);
            assert_eq!(doc.history.undo_len(), 1);
            assert!(doc.history.is_dirty());
            assert_eq!(
                editor
                    .app
                    .close_decision(&[SCENE], CloseReason::SessionExit),
                CloseDecision::Defer
            );
            let ui = match source {
                SCENE => &mut scene,
                PREVIEW => &mut preview,
                _ => &mut console,
            };
            key(
                &mut editor,
                source,
                ui,
                KeyCode::Character("z".into()),
                primary(),
            )?;
            let doc = &editor.app.workspace.document;
            assert_eq!(doc.curve.keys()[1].mode, TangentMode::Auto);
            assert!(!doc.history.is_dirty());
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            assert_eq!(
                editor.app.workspace.canvas.curve.keys()[1].mode,
                TangentMode::Auto
            );
        }
        Ok(())
    }

    #[test]
    fn c01_insert_and_delete_curve_keys_replay_in_document_order() -> Result<()> {
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        let plot = find(&scene, "curve-plot")?;
        assert!(scene.tree.set_focus_in(scene.root, plot));
        let initial = editor.app.workspace.document.curve.snapshot();
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Insert,
            Modifiers::default(),
        )?;
        assert_eq!(editor.app.workspace.document.curve.keys().len(), 4);
        let inserted = editor.app.workspace.document.curve.snapshot();
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Delete,
            Modifiers::default(),
        )?;
        assert_eq!(editor.app.workspace.document.curve.keys().len(), 3);
        assert_eq!(editor.app.workspace.document.history.undo_len(), 2);
        for state in [&inserted, &initial] {
            key(
                &mut editor,
                PREVIEW,
                &mut preview,
                KeyCode::Character("z".into()),
                primary(),
            )?;
            assert!(editor.app.workspace.document.curve.matches_snapshot(state));
        }
        assert!(!editor.app.workspace.document.history.is_dirty());
        Ok(())
    }

    #[test]
    fn v01_rotation_edit_and_replay_dirty_the_scene_without_a_gpu() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let y = labelled(&scene, "Rotation Y")?;
        click(&mut editor, SCENE, &mut scene, y)?;
        editor.app.workspace.scene_dirty = false;
        enter(&mut editor, SCENE, &mut scene, "0.42")?;
        let workspace = &mut editor.app.workspace;
        assert!(workspace.scene_dirty);
        assert_eq!(
            workspace.document.targets.objects[0].rotation,
            [0.0, 0.42, 0.0, 1.0]
        );
        workspace.scene_dirty = false;
        assert!(workspace.replay(&mut scene, super::super::HistoryDirection::Undo)?);
        assert!(workspace.scene_dirty);
        assert_eq!(
            workspace.document.targets.objects[0].rotation,
            [0.0, 0.0, 0.0, 1.0]
        );
        Ok(())
    }

    fn unavailable_gpu(error: impl Into<Box<dyn std::error::Error>>) -> Result<()> {
        let error = error.into();
        if std::env::var_os("FRET_REQUIRE_GPU").is_some() {
            return Err(error);
        }
        eprintln!("Skipping editor pixel readback: {error}");
        Ok(())
    }

    #[test]
    fn v01_rotation_edit_changes_viewport_pixels_and_undo_restores_them() -> Result<()> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends =
            (wgpu::Instance::enabled_backend_features() - wgpu::Backends::NOOP).with_env();
        let instance = wgpu::Instance::new(descriptor);
        let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
            Ok(adapter) => adapter,
            Err(error) => return unavailable_gpu(error),
        };
        let mut gpu = Gpu::new(&adapter)?;
        if !gpu.reads_pixels {
            return unavailable_gpu("Adapter does not support pixel readback");
        }
        // Probe transfer support separately. Rendering and pixel assertions always fail hard.
        if let Err(error) = gpu.pixels() {
            return unavailable_gpu(error);
        }
        assert!(gpu.reads_pixels);
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let mut render = |editor: &mut HeadlessEditor, scene: &mut HostedSurface| {
            let (_, submission) = gpu.frame(editor, SCENE, scene, SIZE)?;
            gpu.wait(submission)?;
            scene_pixels(&gpu, scene_bounds(scene)?)
        };
        let before = render(&mut editor, &mut scene)?;
        let y = labelled(&scene, "Rotation Y")?;
        click(&mut editor, SCENE, &mut scene, y)?;
        enter(&mut editor, SCENE, &mut scene, "0.42")?;
        assert_eq!(
            editor.app.workspace.document.targets.objects[0].rotation,
            [0.0, 0.42, 0.0, 1.0]
        );
        let rotated = render(&mut editor, &mut scene)?;
        let changed = before
            .iter()
            .zip(rotated)
            .filter(|(a, b)| a[..3].iter().zip(&b[..3]).any(|(a, b)| a.abs_diff(*b) >= 8))
            .count();
        assert!(changed > 128, "{changed} changed viewport pixels");
        assert!(
            editor
                .app
                .workspace
                .document
                .replay(super::super::HistoryDirection::Undo)?
        );
        assert_eq!(render(&mut editor, &mut scene)?, before);
        Ok(())
    }

    #[test]
    fn editor_scene_redraws_reuse_prepared_ui() -> Result<()> {
        let backends = wgpu::Instance::enabled_backend_features();
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends = (backends - wgpu::Backends::NOOP).with_env();
        descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
        let instance = wgpu::Instance::new(descriptor);
        let adapter = match pollster::block_on(instance.request_adapter(&Default::default())) {
            Ok(adapter) => Some(adapter),
            Err(_) if backends.contains(wgpu::Backends::NOOP) => {
                let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
                descriptor.backends = wgpu::Backends::NOOP;
                descriptor.backend_options.noop = wgpu::NoopBackendOptions::enabled();
                let noop = wgpu::Instance::new(descriptor);
                Some(pollster::block_on(
                    noop.request_adapter(&Default::default()),
                )?)
            }
            Err(error) => {
                eprintln!("Editor redraw gate is exercising retained UI only: {error}");
                None
            }
        };
        let (mut editor, mut ui, _, _) = HeadlessEditor::new()?;
        if let Some(adapter) = adapter {
            let mut gpu = Gpu::new(&adapter)?;
            if gpu.reads_pixels
                && let Err(error) = gpu.pixels()
            {
                unavailable_gpu(error)?;
                gpu.reads_pixels = false;
            }
            return check_scene_redraws(&mut editor, &mut ui, &mut gpu);
        }
        let mut extent = None;
        for size in [SIZE, NARROW_SIZE] {
            for _ in 0..4 {
                editor.frame(SCENE, &mut ui, size, Duration::ZERO)?;
            }
            scene_bounds(&ui)?;
            let resized = Some(viewport_extent(&editor, &ui)?);
            assert_ne!(extent, resized);
            extent = resized;
            let key = ui.draw_list().cache_key();
            editor.app.workspace.camera.orbit(58.0, 21.0);
            editor.app.workspace.scene_dirty = true;
            editor.frame(SCENE, &mut ui, size, Duration::ZERO)?;
            assert_eq!(ui.draw_list().cache_key(), key);
        }
        Ok(())
    }

    #[test]
    fn editor_picker_paints_again_after_gpu_recovery_while_closed() -> Result<()> {
        use super::super::SharedGpuContext;
        use fret_wgpu::studio_materials::SV_MATERIAL;

        let instance = wgpu::Instance::default();
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("Editor picker recovery requires a GPU adapter");
            return Ok(());
        };
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;
        let config =
            fret_host::SharedGpuConfig::new(instance, adapter, device, queue, Default::default());
        let mut gpu = SharedGpuContext::from_shared(&config)?.ok_or("Device lost")?;
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let path = scene.store.path("editor.color_plane_material");
        let redraw = |editor: &mut HeadlessEditor,
                      scene: &mut HostedSurface,
                      gpu: &mut SharedGpuContext| {
            let input = frame_input(scene.root, SIZE);
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            editor.app.prepare_gpu_target(SCENE, gpu, TARGET);
            let _ =
                editor
                    .app
                    .before_frame(SCENE, scene, gpu, &mut encoder, input, &mut editor.text);
            gpu.queue.submit([encoder.finish()]);
            scene
                .store
                .get(path)
                .and_then(|value| value.as_i64())
                .unwrap()
        };
        let trigger = super::super::color_trigger(&scene)?;
        click(&mut editor, SCENE, &mut scene, trigger)?;
        let first = redraw(&mut editor, &mut scene, &mut gpu);
        assert!(first > 0);
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Escape,
            Default::default(),
        )?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(300))?;
        assert_eq!(redraw(&mut editor, &mut scene, &mut gpu), first);

        gpu.renderer = WgpuUiRenderer::new(&gpu.device, &gpu.adapter)?;
        editor.app.on_gpu_recovered(&mut gpu);
        // ReservedId would leave the old positive value in the store.
        assert_eq!(redraw(&mut editor, &mut scene, &mut gpu), 0);
        assert!(gpu.renderer.material_id(SV_MATERIAL).is_none());
        let trigger = super::super::color_trigger(&scene)?;
        click(&mut editor, SCENE, &mut scene, trigger)?;
        let reopened = redraw(&mut editor, &mut scene, &mut gpu);
        assert!(reopened > 0);
        assert_eq!(
            reopened,
            i64::from(gpu.renderer.material_id(SV_MATERIAL).unwrap().0)
        );
        Ok(())
    }

    #[test]
    fn editor_picker_paints_okhsl_hue_and_checkerboard_alpha_tracks() -> Result<()> {
        let mut descriptor = wgpu::InstanceDescriptor::new_without_display_handle();
        descriptor.backends =
            (wgpu::Instance::enabled_backend_features() - wgpu::Backends::NOOP).with_env();
        let instance = wgpu::Instance::new(descriptor);
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("Editor color track readback requires a GPU adapter");
            return Ok(());
        };
        let mut gpu = Gpu::new(&adapter)?;
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let trigger = super::super::color_trigger(&scene)?;
        click(&mut editor, SCENE, &mut scene, trigger)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        let mut images = Vec::new();
        for (mode, name) in [(0., "hsv"), (1., "okhsl")] {
            if mode == 1. {
                let button = labelled(&scene, "OKHSL")?;
                click(&mut editor, SCENE, &mut scene, button)?;
            }
            let (_, submission) = gpu.frame(&mut editor, SCENE, &mut scene, SIZE)?;
            gpu.wait(submission)?;
            let list = scene.draw_list();
            let picker = gpu
                .renderer
                .material_id(fret_wgpu::studio_materials::SV_MATERIAL)
                .unwrap();
            let tracks = list
                .commands()
                .iter()
                .filter_map(|cmd| {
                    let DrawCmd::CustomMaterial {
                        bounds,
                        material,
                        payload,
                        ..
                    } = cmd
                    else {
                        return None;
                    };
                    (*material == picker).then(|| {
                        (
                            *bounds,
                            bytemuck::pod_read_unaligned::<[f32; 8]>(
                                list.material_payload(*payload).unwrap(),
                            ),
                        )
                    })
                })
                .collect::<Vec<_>>();
            assert_eq!(tracks.len(), 3);
            let (_, hue_params) = tracks.iter().find(|(_, params)| params[0] == 2.).unwrap();
            let (_, alpha_params) = tracks.iter().find(|(_, params)| params[0] == 3.).unwrap();
            assert_eq!(hue_params[1], mode);
            let tint = editor.app.workspace.document.targets.objects[0].tint;
            for (actual, expected) in alpha_params[4..].iter().zip(tint.to_array()) {
                assert!((actual - expected).abs() < 1e-5);
            }

            let mount = editor.app.workspace.inspector.skin_mount();
            let [hue, alpha] = ["hue_track", "alpha_track"].map(|part| {
                mount
                    .live_nodes()
                    .find_map(|node| {
                        if mount.part(node) == Some(part)
                            && scene.tree.eligibility(node).is_painted()
                        {
                            return scene.tree.visual_bounds(node);
                        }
                        None
                    })
                    .unwrap()
            });
            let pixels = gpu.pixels()?;
            let pixel = |bounds: Rect, u: f32, v: f32| {
                let x = (bounds.x + bounds.width * u) as usize;
                let y = (bounds.y + bounds.height * v) as usize;
                let index = (y * SIZE[0] as usize + x) * 4;
                <[u8; 4]>::try_from(&pixels[index..index + 4]).unwrap()
            };
            if let Some(dir) = std::env::var_os("FRET_GOLDEN_ARTIFACT_DIR") {
                let path = std::path::PathBuf::from(dir).join(format!("editor-picker-{name}.png"));
                let mut png = png::Encoder::new(std::fs::File::create(path)?, SIZE[0], SIZE[1]);
                png.set_color(png::ColorType::Rgba);
                png.write_header()?.write_image_data(&pixels)?;
            }
            let bright = pixel(alpha, 0.07, 0.75);
            let dark = pixel(alpha, 0.11, 0.75);
            assert!(
                bright[1].saturating_sub(dark[1]) > 25,
                "alpha checkerboard in {alpha:?}: {bright:?}, {dark:?}"
            );
            images.push([0.23, 0.43, 0.69].map(|u| pixel(hue, u, 0.5)));
        }
        assert_ne!(images[0], images[1]);
        Ok(())
    }

    #[test]
    fn shared_theme_reaches_all_surfaces_and_system_contrast_wins() -> Result<()> {
        let (mut editor, mut scene, mut logs, mut preview) = HeadlessEditor::new()?;
        let mut preferences = fret_host::session::HostEnvironment::default();
        preferences.theme = Some(winit::window::Theme::Light);
        for (explicit, system, expected) in [
            (false, false, "#f4f4f5"),
            (true, false, "#050506"),
            (false, true, "#050506"),
            (false, false, "#f4f4f5"),
        ] {
            preferences.high_contrast = explicit;
            editor.app.dock_environment(&preferences);
            for (id, ui) in [
                (PREVIEW, &mut preview),
                (CONSOLE, &mut logs),
                (SCENE, &mut scene),
            ] {
                let mut env =
                    fret_data::SurfaceEnvironment::new(frame_input(ui.root, SIZE).viewport, 1., 1.);
                env.high_contrast = system;
                ui.store.set_surface_environment(&ui.tree, ui.root, env);
                editor.frame(id, ui, SIZE, Duration::ZERO)?;
                if id == CONSOLE {
                    let row = editor
                        .app
                        .console
                        .rows
                        .pool
                        .row_mount(&(super::super::LOG_COUNT - 1))
                        .unwrap()
                        .root();
                    let time = ui.tree.find_by_key(row, "time").unwrap();
                    assert_eq!(
                        ui.tree.node_foreground(time),
                        fret_render::Color::from_hex(if explicit || system {
                            "#d8d8e0"
                        } else {
                            "#52525b"
                        })
                        .unwrap()
                    );
                }
                if id == PREVIEW {
                    assert_eq!(
                        ui.tree
                            .style(editor.app.preview.trigger)
                            .unwrap()
                            .background,
                        fret_render::Color::from_hex(if explicit || system {
                            "#0a0a0d"
                        } else {
                            "#ffffff"
                        })
                        .unwrap()
                    );
                }
                let mut root = ui.root;
                while ui.tree.style(root).unwrap().background.a == 0.0 {
                    root = ui.tree.children(root)[0];
                }
                assert_eq!(
                    ui.tree.style(root).unwrap().background,
                    fret_render::Color::from_hex(expected).unwrap(),
                    "{id:?} {explicit} {system}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn editor_dock_preferences_apply_without_a_scene_frame() -> Result<()> {
        let (mut text, mut preferences) = (
            super::super::editor_fonts(false),
            fret_host::session::HostEnvironment::default(),
        );
        let (mut editor, _, _, _) = Editor::new(&mut text)?;
        assert_eq!(editor.dock_chrome_theme(), None);
        for (locale, factor, direction) in [
            ("ar", 2., LayoutDirection::Rtl),
            ("en", 1., LayoutDirection::Ltr),
        ] {
            preferences.locale = Some(locale.into());
            preferences.text_scale_factor = factor;
            editor.dock_environment(&preferences);
            let metrics = editor.dock_metrics().unwrap();
            assert_eq!(metrics.direction, direction);
            assert_eq!(metrics.font_scale, factor);
        }
        Ok(())
    }

    fn primary() -> Modifiers {
        Modifiers {
            meta: cfg!(target_os = "macos"),
            ctrl: !cfg!(target_os = "macos"),
            ..Default::default()
        }
    }

    fn enter(
        editor: &mut HeadlessEditor,
        id: SurfaceId,
        ui: &mut HostedSurface,
        value: &str,
    ) -> Result<Vec<HostCommand>> {
        key(editor, id, ui, KeyCode::Character("a".into()), primary())?;
        editor.dispatch(id, ui, InputEvent::TextCommit(value.into()))?;
        key(editor, id, ui, KeyCode::Enter, Default::default())
    }

    #[test]
    fn flagship_right_click_runs_outliner_command() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        ux_smoke::assert_no_origin_ghost_buttons(&scene.tree);
        editor.open_outliner_context(&mut scene, 0)?;
        let context = find(&scene, "context_panel")?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(110))?;
        assert!(scene.tree.layers().contains(context));
        let items = scene
            .store
            .get(scene.store.find_path("editor.context_items").unwrap())
            .unwrap()
            .as_list()
            .unwrap();
        for (label, hint) in [("Rename", "F2"), ("Delete", "Delete")] {
            let row = items
                .iter()
                .filter_map(UiValue::as_object)
                .find(|row| row["label"].as_str() == Some(label))
                .unwrap();
            assert_eq!(row["shortcut"].as_str(), Some(hint));
        }
        let rename = labelled(&scene, "Rename")?;
        click(&mut editor, SCENE, &mut scene, rename)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert!(!scene.tree.layers().contains(context));
        assert!(
            scene
                .tree
                .focused()
                .is_some_and(|node| scene.tree.is_text_editing(node))
        );
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Delete,
            Default::default(),
        )?;
        assert!(editor.app.workspace.document.targets.objects[0].alive);
        assert!(!editor.app.workspace.document.history.is_dirty());
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character("a".into()),
            primary(),
        )?;
        editor.dispatch(
            SCENE,
            &mut scene,
            InputEvent::TextCommit("Renamed from menu".into()),
        )?;
        dispatch_key_down(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Enter,
            Default::default(),
        )?;
        assert_eq!(
            editor.app.workspace.document.targets.objects[0].name,
            "Renamed from menu"
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert_eq!(
            editor.app.workspace.document.targets.objects[0].name,
            "Renamed from menu"
        );
        assert!(editor.app.workspace.document.history.is_dirty());
        // Route both shortcuts through the mounted workspace so command availability
        // is republished between Undo and Redo, just as it is after a native key event.
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .ok_or("Missing renamed row")?;
        click(&mut editor, SCENE, &mut scene, label)?;
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character("z".into()),
            primary(),
        )?;
        assert!(editor.app.workspace.document.history.redo_entry().is_some());
        assert_eq!(
            editor.app.workspace.document.targets.objects[0].name,
            "Sector 0001"
        );
        assert!(!editor.app.workspace.document.history.is_dirty());
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character("y".into()),
            primary(),
        )?;
        assert_eq!(
            editor.app.workspace.document.targets.objects[0].name,
            "Renamed from menu"
        );
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Character("s".into()),
            primary(),
        )?;
        assert!(!editor.app.workspace.document.history.is_dirty());
        ux_smoke::assert_no_origin_ghost_buttons(&scene.tree);
        Ok(())
    }

    fn labelled(ui: &HostedSurface, name: &str) -> Result<NodeId> {
        let mut nodes = vec![ui.root];
        while let Some(node) = nodes.pop() {
            if ui.tree.eligibility(node).is_painted()
                && ui.tree.semantic_node(node).and_then(|n| n.label).as_deref() == Some(name)
            {
                return Ok(node);
            }
            nodes.extend(ui.tree.children(node).iter().rev().copied());
        }
        Err(format!("Missing accessible control {name}").into())
    }

    fn field(ui: &HostedSurface, name: &str, part: &str) -> Result<NodeId> {
        let tree = &ui.tree;
        let row = tree
            .node_ids()
            .find_map(|node| {
                (tree.text_content(node)?.as_str() == name).then_some(())?;
                std::iter::successors(tree.parent(node), |&parent| tree.parent(parent))
                    .find(|&parent| tree.key(parent) == Some("property"))
            })
            .ok_or_else(|| format!("Missing field {name}"))?;
        tree.find_by_key(row, part)
            .ok_or_else(|| format!("Missing {part} in {name}").into())
    }

    #[test]
    fn editor_menu_selection_undoes_redoes_and_sets_a_save_point() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let checkbox = field(&scene, "Visible", "boolean-field")?;
        let visible = *scene
            .tree
            .children(checkbox)
            .first()
            .ok_or("Visible checkbox trigger")?;
        let initially_visible = editor.app.workspace.document.targets.objects[0].visible;
        click(&mut editor, SCENE, &mut scene, visible)?;
        assert!(editor.app.workspace.document.history.is_dirty());
        assert_eq!(editor.app.pane_title(SCENE), Some("Scene *"));
        assert_eq!(editor.app.pane_title(PREVIEW), Some("Preview *"));
        assert_eq!(
            editor.app.close_decision(&[PREVIEW], CloseReason::Window),
            CloseDecision::Allow
        );
        assert_eq!(
            editor.app.close_decision(&[CONSOLE], CloseReason::Window),
            CloseDecision::Allow
        );
        assert_eq!(
            editor
                .app
                .close_decision(&[SCENE, CONSOLE, PREVIEW], CloseReason::SessionExit),
            CloseDecision::Defer
        );

        for (menu, item, expected_visibility) in [
            ("Edit", "Undo", initially_visible),
            ("Edit", "Redo", !initially_visible),
            ("File", "Set save point", !initially_visible),
        ] {
            let header = labelled(&scene, menu)?;
            click(&mut editor, SCENE, &mut scene, header)?;
            editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(150))?;
            let entry = labelled(&scene, item)?;
            let layer = scene
                .tree
                .surface_layers(scene.root)
                .find(|layer| layer.kind == fret_core::behaviors::LayerKind::Menu)
                .ok_or("missing open menu")?;
            assert!(
                std::iter::successors(Some(entry), |&node| scene.tree.parent(node))
                    .any(|node| node == layer.root)
            );
            dispatch_click(&mut editor, SCENE, &mut scene, entry)?;
            assert_eq!(
                editor.app.workspace.document.history.is_dirty(),
                item == "Redo"
            );
            assert_eq!(
                editor.app.workspace.document.targets.objects[0].visible, expected_visibility,
                "{item}"
            );
            assert!(
                scene.tree.layer_surface(layer.root).is_none()
                    || scene
                        .tree
                        .pseudo_state(layer.root)
                        .contains(PseudoState::EXITING),
                "{item}"
            );
            editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(150))?;
            assert!(scene.tree.layer_surface(layer.root).is_none());
        }
        assert!(!editor.app.workspace.document.history.is_dirty());
        assert_eq!(editor.app.pane_title(SCENE), Some("Scene"));
        assert_eq!(
            editor
                .app
                .close_decision(&[SCENE], CloseReason::SessionExit),
            CloseDecision::Allow
        );
        assert_eq!(
            editor.app.close_decision(&[SCENE], CloseReason::Window),
            CloseDecision::Cancel
        );
        assert_eq!(
            editor.app.close_decision(&[PREVIEW], CloseReason::Window),
            CloseDecision::Allow
        );
        assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn snap_orbit_accepts_one_checked_request_from_mouse_and_keyboard() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let initial = editor.app.workspace.snap(&scene);
        for (index, checked) in [initial, !initial, initial].into_iter().enumerate() {
            let header = labelled(&scene, "View")?;
            click(&mut editor, SCENE, &mut scene, header)?;
            editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
            let entry = labelled(&scene, "Snap orbit to 15°")?;
            assert_eq!(
                scene
                    .tree
                    .pseudo_state(entry)
                    .contains(PseudoState::CHECKED),
                checked
            );
            if index == 2 {
                break;
            }
            if index == 1 {
                for _ in 0..4 {
                    if scene.tree.focused() == Some(entry) {
                        break;
                    }
                    key(
                        &mut editor,
                        SCENE,
                        &mut scene,
                        KeyCode::Arrow(NavDirection::Down),
                        Default::default(),
                    )?;
                }
                assert_eq!(scene.tree.focused(), Some(entry));
                key(
                    &mut editor,
                    SCENE,
                    &mut scene,
                    KeyCode::Enter,
                    Default::default(),
                )?;
            } else {
                click(&mut editor, SCENE, &mut scene, entry)?;
            }
            assert_eq!(editor.app.workspace.snap(&scene), !checked);
            editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        }
        Ok(())
    }

    #[test]
    fn outliner_eye_and_inspector_visibility_share_undo_history() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let state = |editor: &HeadlessEditor| {
            let document = &editor.app.workspace.document;
            (
                document.targets.objects[0].visible,
                document.history.cursor(),
            )
        };
        let checkbox = field(&scene, "Visible", "boolean-field")?;
        let visible = scene
            .tree
            .children(checkbox)
            .first()
            .copied()
            .ok_or("Visible checkbox trigger")?;
        click(&mut editor, SCENE, &mut scene, visible)?;
        assert_eq!(state(&editor), (false, 1));

        let row = editor
            .app
            .workspace
            .hierarchy
            .row(0)
            .ok_or("Outliner row")?;
        let eye = scene
            .tree
            .find_by_key(row, "outline-eye")
            .ok_or("Eye button")?;
        click(&mut editor, SCENE, &mut scene, eye)?;
        assert!(state(&editor).0);

        for expected in [(false, 1), (true, 0)] {
            key(
                &mut editor,
                SCENE,
                &mut scene,
                KeyCode::Character("z".into()),
                primary(),
            )?;
            assert_eq!(state(&editor), expected);
        }
        Ok(())
    }

    #[test]
    fn outliner_layer_button_targets_the_filtered_row_key() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        keyed_click(&mut editor, SCENE, &mut scene, "outline-search")?;
        enter(&mut editor, SCENE, &mut scene, "Sector 0002")?;
        let workspace = &editor.app.workspace;
        let view = workspace.hierarchy.view();
        let row_key = RowKey::Uint(10);
        assert!(view.visible_typed_keys().eq([&row_key]));
        let mount = view
            .row_mount(&row_key.focus_key())
            .ok_or("Filtered Outliner row")?;
        let layer = scene
            .tree
            .find_by_key(mount.root(), "outline-layer")
            .ok_or("Missing Outliner layer button")?;
        assert_eq!(mount.tag(layer), Some("base_button"));
        assert_eq!(
            scene.tree.semantic_node(layer).and_then(|node| node.label),
            Some("Change layer".into())
        );
        assert!(
            !scene
                .tree
                .pseudo_state(layer)
                .contains(PseudoState::CHECKED)
        );
        let selected = workspace.selected.clone();

        click(&mut editor, SCENE, &mut scene, layer)?;

        assert!(
            scene
                .tree
                .pseudo_state(layer)
                .contains(PseudoState::CHECKED)
        );
        assert_eq!(editor.app.workspace.selected, selected);
        assert_eq!(
            super::super::get_str(&scene.store, "editor.status"),
            Some("Object moved to layer 2")
        );
        Ok(())
    }

    #[test]
    fn asset_click_updates_grid_and_active_asset() -> Result<()> {
        use fret_core::semantics::SemanticsFlags;

        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let stage = labelled(&scene, "Stage")?;
        let row_key = fret_grid::RowKey::Uint(STAGE.0);
        click(&mut editor, SCENE, &mut scene, stage)?;
        let selected = |editor: &HeadlessEditor| {
            editor
                .app
                .workspace
                .assets
                .grid
                .selected()
                .contains(&row_key)
        };
        assert!(selected(&editor));
        assert_eq!(
            scene
                .store
                .find_path("editor.active_asset")
                .and_then(|path| scene.store.get(path)),
            Some(&fret_core::UiValue::U64(STAGE.0))
        );
        assert!(
            scene
                .tree
                .semantic_node(stage)
                .unwrap()
                .flags
                .contains(SemanticsFlags::SELECTED)
        );

        scene.tree.set_input_modifiers(primary());
        click(&mut editor, SCENE, &mut scene, stage)?;
        assert!(!selected(&editor));
        assert!(
            !scene
                .tree
                .semantic_node(stage)
                .unwrap()
                .flags
                .contains(SemanticsFlags::SELECTED)
        );
        Ok(())
    }

    #[test]
    fn ordinary_asset_click_replaces_the_previous_selection() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        for (label, id) in [("Stage", STAGE), ("Optics", super::super::studio::OPTICS)] {
            let tile = labelled(&scene, label)?;
            click(&mut editor, SCENE, &mut scene, tile)?;
            assert_eq!(
                editor.app.workspace.assets.selection_value(),
                fret_core::UiValue::List([id.0.into()].into()),
            );
            assert_eq!(
                scene
                    .store
                    .find_path("editor.active_asset")
                    .and_then(|path| scene.store.get(path)),
                Some(&fret_core::UiValue::U64(id.0))
            );
        }
        Ok(())
    }

    #[test]
    fn preview_browser_reaches_first_middle_and_last_mesh_at_scaled_row_heights() -> Result<()> {
        use fret_inspector::asset::{AssetId, AssetInfo};

        for (text_scale, hud_scale, dpi) in [
            (1.0, 1.0, 1.0),
            (1.5, 1.0, 1.0),
            (2.0, 1.0, 1.25),
            (2.0, 1.25, 1.5),
        ] {
            let (mut editor, _, _, mut preview) = HeadlessEditor::new()?;
            for asset in [STAGE, super::super::studio::PROXY_MESH] {
                assert!(
                    editor
                        .app
                        .edit_catalog(|catalog| catalog.remove(asset))
                        .is_some()
                );
            }
            for index in 0..21 {
                editor.app.edit_catalog(|catalog| {
                    catalog.insert(AssetInfo::new(
                        AssetId(10_000 + index),
                        format!("orbit-{index:02}"),
                        format!("Orbit {index:02}"),
                        "Mesh",
                    ))
                })?;
            }
            let screen = UiSurface::ScreenOverlay {
                width: 520.0 * hud_scale,
                height: 500.0 * hud_scale,
                scale_factor: dpi,
            };
            let viewport = fret_core::layout::ViewportMetrics::new(screen.logical_size().into());
            let environment = fret_data::SurfaceEnvironment::new(viewport, dpi, dpi)
                .with_hud_scale(hud_scale)
                .with_font_scale(text_scale);
            preview
                .store
                .set_surface_environment(&preview.tree, preview.root, environment);
            let mut input = frame_input(preview.root, [520, 500]).for_surface(screen);
            input.viewport = environment.viewport;
            input.delta_seconds = 0.2;
            let step = |editor: &mut HeadlessEditor, preview: &mut HostedSurface| -> Result<()> {
                editor.frame_with_input(PREVIEW, preview, input, Duration::from_millis(200))?;
                Ok(())
            };
            step(&mut editor, &mut preview)?;
            let trigger = center(&preview, editor.app.preview.trigger);
            for phase in [
                PointerPhase::Down(PointerButton::Primary),
                PointerPhase::Up(PointerButton::Primary),
            ] {
                let (response, _) = editor.dispatch_input(
                    PREVIEW,
                    &mut preview,
                    input,
                    phase.at(PointerId::Mouse, trigger),
                )?;
                assert!(response.consumed);
            }
            step(&mut editor, &mut preview)?;
            step(&mut editor, &mut preview)?;
            let input_rect = preview
                .tree
                .bounds(labelled(&preview, "Search meshes")?)
                .unwrap();
            let clear = preview
                .tree
                .bounds(editor.app.preview.picker.parts().clear().unwrap())
                .unwrap();
            assert!(input_rect.height >= 18. * text_scale + 8., "{input_rect:?}");
            assert!(
                clear.height >= 18. * text_scale + 8. && clear.width >= 18. * text_scale + 8.,
                "{clear:?}"
            );
            let expected = 24.0 * text_scale * hud_scale;
            let picker = &editor.app.preview.picker;
            assert_eq!(picker.result_count(), 21);
            let results = picker.parts().results();
            assert!(picker.result_row(&preview.tree, AssetId(10_020)).is_none());
            let viewport = preview.tree.visual_bounds(results).unwrap();
            for index in [0, 10, 20] {
                if index != 0 {
                    assert!(
                        preview
                            .tree
                            .set_scroll_offset(results, [0.0, index as f32 * expected])
                    );
                    step(&mut editor, &mut preview)?;
                }
                let row = editor
                    .app
                    .preview
                    .picker
                    .result_row(&preview.tree, AssetId(10_000 + index))
                    .ok_or("missing scaled mesh row")?;
                let bounds = preview.tree.visual_bounds(row).unwrap();
                assert!(
                    (bounds.height - expected).abs() < 0.02,
                    "{text_scale}x/{hud_scale}x index {index}: {bounds:?}"
                );
                assert!(
                    viewport
                        .intersection(bounds)
                        .is_some_and(|visible| visible.height >= expected - 0.02)
                );
                let target = preview.tree.hit_test(preview.root, center(&preview, row));
                assert!(
                    std::iter::successors(target, |&node| preview.tree.parent(node))
                        .any(|node| node == row),
                    "{text_scale}x/{hud_scale}x row {index} at {bounds:?}, hit {target:?}"
                );
            }
            let search = preview
                .controls
                .control(editor.app.preview.picker.parts().search())
                .unwrap();
            let suggestions = preview
                .controls
                .state(search)
                .unwrap()
                .part(fret_base::PartId("content"))
                .unwrap();
            let (response, _) = editor.dispatch_input(
                PREVIEW,
                &mut preview,
                input,
                InputEvent::TextCommit("Orbit 10".into()),
            )?;
            assert!(response.consumed);
            step(&mut editor, &mut preview)?;
            let option = preview
                .tree
                .children(suggestions)
                .iter()
                .copied()
                .find(|&node| {
                    preview
                        .tree
                        .semantic_node(node)
                        .and_then(|semantic| semantic.label)
                        .as_deref()
                        == Some("Orbit 10 - Mesh - orbit-10")
                        && preview.tree.children(node).iter().any(|&child| {
                            preview
                                .tree
                                .text_content(child)
                                .is_some_and(|text| text.as_str() == "Orbit 10")
                        })
                })
                .ok_or("missing matching MeshSearch option")?;
            let bounds = preview.tree.visual_bounds(option).unwrap();
            assert!(
                (bounds.height - expected).abs() < 0.02 && bounds.width > 0.0,
                "{text_scale}x/{hud_scale}x suggestion {bounds:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn outliner_pool_rows_follow_the_controller_at_normal_and_double_text_scale() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        for (text_scale, expected) in [(1.0, 28.4), (2.0, 50.8)] {
            let mut input = frame_input(scene.root, SIZE);
            let environment = fret_data::SurfaceEnvironment::new(input.viewport, 1.0, 1.0)
                .with_font_scale(text_scale);
            scene
                .store
                .set_surface_environment(&scene.tree, scene.root, environment);
            input.viewport = environment.viewport;
            for _ in 0..2 {
                editor.frame_with_input(SCENE, &mut scene, input, Duration::ZERO)?;
            }
            let rows = &editor.app.workspace.hierarchy;
            let first = scene.tree.visual_bounds(rows.row(0).unwrap()).unwrap();
            let second = scene.tree.visual_bounds(rows.row(1).unwrap()).unwrap();
            assert!((first.height - expected).abs() < 0.02, "{first:?}");
            assert!((second.height - expected).abs() < 0.02, "{second:?}");
            assert!(
                (second.y - first.y - expected).abs() < 0.02,
                "{first:?} {second:?}"
            );
        }
        Ok(())
    }

    #[test]
    fn restored_console_plans_the_first_frame_at_the_window_height() -> Result<()> {
        let (mut editor, _, mut logs, _) = HeadlessEditor::new()?;
        editor.app.on_surface_destroyed(CONSOLE, &mut logs);
        let mut logs = editor.app.restore_tab(CONSOLE).unwrap();
        editor.frame(CONSOLE, &mut logs, [SIZE[0], 420], Duration::ZERO)?;

        let rows = &editor.app.console.rows;
        let viewport = logs.tree.scroll_viewport_rect(rows.panel).unwrap();
        let bottom = rows.axis.scroll_limit(f64::from(viewport.height));
        let first = rows.axis.lookup(bottom);
        assert_eq!(
            rows.window,
            first.saturating_sub(3)..editor.app.console.count
        );
        assert!(
            rows.window
                .clone()
                .all(|i| rows.pool.row_mount(&i).is_some())
        );
        assert_eq!(rows.offset, bottom);
        assert_eq!(
            logs.tree.scroll_offset(rows.panel)[1],
            logs.tree.scroll_limit(rows.panel)[1]
        );
        Ok(())
    }

    #[test]
    fn console_double_text_scale_allocates_room_for_details_and_adjacent_rows() -> Result<()> {
        let (mut editor, _, mut logs, _) = HeadlessEditor::new()?;
        editor.app.console.clear(&mut logs);
        for _ in 0..3 {
            editor.app.console.append(&mut logs);
        }
        assert!(editor.app.console.variable);
        let mut input = frame_input(logs.root, [960, 480]);
        let environment =
            fret_data::SurfaceEnvironment::new(input.viewport, 1.0, 1.0).with_font_scale(2.0);
        logs.store
            .set_surface_environment(&logs.tree, logs.root, environment);
        input.viewport = environment.viewport;
        for _ in 0..3 {
            editor.frame_with_input(CONSOLE, &mut logs, input, Duration::ZERO)?;
        }
        let pool = &editor.app.console.rows.pool;
        let row = |index, key| -> Result<Rect> {
            let mount = pool
                .row_mount(&index)
                .ok_or("missing mounted console row")?;
            let node = logs
                .tree
                .find_by_key(mount.root(), key)
                .ok_or("missing console row part")?;
            let text = logs
                .tree
                .visual_bounds(node)
                .ok_or("missing console text bounds")?;
            let cell = logs
                .tree
                .parent(node)
                .and_then(|p| logs.tree.visual_bounds(p))
                .ok_or("missing console part bounds")?;
            assert!(text.height > 0.0 && text.height <= cell.height && text.width > 0.0);
            assert!((text.y + text.height * 0.5 - cell.y - cell.height * 0.5).abs() < 1.1);
            Ok(cell)
        };
        let message = row(0, "message")?;
        let detail = row(0, "detail")?;
        let next = row(1, "message")?;
        let third = row(2, "message")?;
        let height = 1.4 * 32.0 + 6.0;
        for bounds in [message, detail, next, third] {
            assert!((bounds.height - height).abs() < 0.02, "{bounds:?}");
            assert!(bounds.width > 0.0);
        }
        assert!((detail.y - message.y - height).abs() < 0.02);
        assert!((next.y - detail.y - height).abs() < 0.02);
        assert!((third.y - next.y - height).abs() < 0.02);
        Ok(())
    }

    #[test]
    fn wrapped_console_rows_update_the_axis_and_shrink_back() -> Result<()> {
        let (mut editor, _, mut logs, _) = HeadlessEditor::new()?;
        editor.app.console.clear(&mut logs);
        for _ in 0..4 {
            editor.app.console.append(&mut logs);
        }
        for (width, scale) in [(1280, 1.), (500, 2.), (280, 2.), (1280, 1.)] {
            editor.scaled_frame(CONSOLE, &mut logs, [width, 900], scale, 1.)?;
            let rows = &editor.app.console.rows;
            let bounds = |i, key| {
                let root = rows.pool.row_mount(&i).unwrap().root();
                logs.tree
                    .visual_bounds(logs.tree.find_by_key(root, key).unwrap())
                    .unwrap()
            };
            let detail = bounds(0, "detail");
            let body = bounds(0, "log-body");
            let next = bounds(1, "log-body");
            assert_eq!(detail.height > 50., scale == 2., "{detail:?}");
            assert!(
                detail.y + detail.height <= next.y + 0.1,
                "{detail:?} {next:?}"
            );
            assert!(
                (rows.axis.prefix(1) - f64::from(body.height)).abs() < 0.02,
                "{body:?} {}",
                rows.axis.prefix(1)
            );
            assert!((next.y - body.y - body.height).abs() < 0.1);
        }
        Ok(())
    }

    #[test]
    fn preview_keyboard_routes_to_the_focused_virtual_browser() -> Result<()> {
        let (mut editor, _, _, mut preview) = HeadlessEditor::new()?;
        let trigger = editor.app.preview.trigger;
        click(&mut editor, PREVIEW, &mut preview, trigger)?;
        editor.frame(
            PREVIEW,
            &mut preview,
            [432, 400],
            Duration::from_millis(200),
        )?;
        let results = editor.app.preview.picker.parts().results();
        assert!(preview.tree.set_focus_in(preview.root, results));
        for direction in [
            NavDirection::Down,
            NavDirection::Down,
            NavDirection::Up,
            NavDirection::Down,
        ] {
            key(
                &mut editor,
                PREVIEW,
                &mut preview,
                KeyCode::Arrow(direction),
                Default::default(),
            )?;
        }
        key(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Enter,
            Default::default(),
        )?;
        assert_eq!(editor.app.workspace.document.targets.preview.mesh, "proxy");
        assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn preview_keyboard_moves_one_active_suggestion_then_dismisses_or_selects() -> Result<()> {
        let (mut editor, _, _, mut preview) = HeadlessEditor::new()?;
        let trigger = editor.app.preview.trigger;
        click(&mut editor, PREVIEW, &mut preview, trigger)?;
        editor.frame(
            PREVIEW,
            &mut preview,
            [432, 400],
            Duration::from_millis(200),
        )?;
        let search = preview
            .controls
            .control(editor.app.preview.picker.parts().search())
            .unwrap();
        let suggestions = preview
            .controls
            .state(search)
            .unwrap()
            .part(fret_base::PartId("content"))
            .unwrap();
        let nav = |editor: &mut HeadlessEditor, ui: &mut HostedSurface, code| {
            key(editor, PREVIEW, ui, code, Default::default())
        };
        nav(
            &mut editor,
            &mut preview,
            KeyCode::Arrow(NavDirection::Down),
        )?;
        let active = |ui: &HostedSurface| {
            ui.tree
                .children(suggestions)
                .iter()
                .position(|&node| ui.tree.state_attr(node, "data-active") == Some("true"))
        };
        let first = active(&preview).expect("active suggestion");
        let nodes = preview.tree.children(suggestions);
        assert_ne!(
            preview.tree.style(nodes[first]).unwrap().background,
            preview.tree.style(nodes[1 - first]).unwrap().background
        );
        nav(
            &mut editor,
            &mut preview,
            KeyCode::Arrow(NavDirection::Down),
        )?;
        assert_eq!(active(&preview), Some(1 - first));
        nav(&mut editor, &mut preview, KeyCode::Arrow(NavDirection::Up))?;
        assert_eq!(active(&preview), Some(first));
        nav(&mut editor, &mut preview, KeyCode::Escape)?;
        assert!(!preview.tree.layers().contains(suggestions));
        assert_eq!(editor.app.workspace.document.history.undo_len(), 0);
        editor.dispatch(PREVIEW, &mut preview, InputEvent::TextCommit("Sta".into()))?;
        nav(
            &mut editor,
            &mut preview,
            KeyCode::Arrow(NavDirection::Down),
        )?;
        nav(&mut editor, &mut preview, KeyCode::Enter)?;
        assert_eq!(editor.app.workspace.document.targets.preview.mesh, "stage");
        assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn preview_picker_settles_its_request_in_the_next_host_batch() -> Result<()> {
        let (mut editor, _, _, mut preview) = HeadlessEditor::new()?;
        let size = [432, 400];
        let trigger = editor.app.preview.trigger;
        click(&mut editor, PREVIEW, &mut preview, trigger)?;
        editor.frame(PREVIEW, &mut preview, size, Duration::from_millis(200))?;
        assert_eq!(
            preview.tree.focused(),
            Some(labelled(&preview, "Search meshes")?)
        );
        editor.dispatch(PREVIEW, &mut preview, InputEvent::TextCommit("Sta".into()))?;
        key(
            &mut editor,
            PREVIEW,
            &mut preview,
            KeyCode::Arrow(NavDirection::Down),
            Default::default(),
        )?;

        let document = &editor.app.workspace.document;
        let revision = document.targets.preview.mesh_revision;
        let undo_count = document.history.undo_len();
        let input = frame_input(preview.root, size);
        let event = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Enter, Default::default()),
            repeat: false,
        };
        preview.prepare_input_layout(
            PREVIEW,
            &event,
            input,
            &mut editor.text,
            editor.app.as_mut(),
        )?;
        let response = preview.controls.dispatch(
            &mut preview.tree,
            &mut preview.store,
            preview.root,
            event,
            Default::default(),
        );
        assert!(response.consumed);
        assert!(preview.store.has_pending_publication(&preview.tree));
        let document = &editor.app.workspace.document;
        assert_eq!(document.targets.preview.mesh_revision, revision);
        assert_eq!(document.history.undo_len(), undo_count);

        let commands = editor.frame(PREVIEW, &mut preview, size, Duration::ZERO)?;
        assert!(
            matches!(commands.as_slice(), [HostCommand::Redraw(SCENE)]),
            "{commands:?}"
        );
        editor.frame(PREVIEW, &mut preview, size, Duration::from_millis(200))?;
        let document = &editor.app.workspace.document;
        assert_eq!(document.targets.preview.mesh, "stage");
        assert_eq!(document.targets.preview.mesh_revision, revision + 1);
        assert_eq!(document.history.undo_len(), undo_count + 1);
        assert_eq!(
            super::super::get_str(&preview.store, "editor.preview_status"),
            Some("Stage")
        );
        assert!(
            !preview
                .tree
                .layers()
                .contains(find(&preview, "asset-picker-panel")?)
        );
        Ok(())
    }

    fn mouse_sample(
        device: u64,
        event: &InputEvent,
    ) -> (InputDeviceId, Option<PointerSequenceKey>) {
        let device = InputDeviceId(device);
        let press = matches!(
            event,
            InputEvent::PointerDown { .. } | InputEvent::PointerUp { .. }
        )
        .then_some(PointerSequenceKey {
            device,
            pointer: PointerId::Mouse,
            button: PointerButton::Primary,
            sequence: PhysicalSequenceId(device.0),
        });
        (device, press)
    }

    #[test]
    fn scene_camera_ignores_a_second_mouse_with_the_same_pointer_id() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let viewport = editor.app.workspace.viewport;
        let point = center(&scene, viewport);
        let input = frame_input(scene.root, SIZE);
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let down = PointerPhase::Down(button).at(id, point);
        let movement = PointerPhase::Move([40.0, 15.0]).at(id, [point[0] + 40.0, point[1] + 15.0]);
        let start = editor.app.workspace.camera.yaw;
        let a = mouse_sample(11, &down);
        editor.dispatch_pointer_input(SCENE, &mut scene, input, a, down.clone())?;
        assert_eq!(
            scene
                .tree
                .pointer_capture_for_device(a.0, id)
                .map(|owner| owner.target()),
            Some(viewport)
        );
        for event in super::super::ignored_escape_presses() {
            editor.dispatch(SCENE, &mut scene, event)?;
            assert!(scene.tree.pointer_capture_for_device(a.0, id).is_some());
        }
        for event in [
            down,
            movement.clone(),
            PointerPhase::Up(button).at(id, point),
            InputEvent::PointerCancel { id },
        ] {
            let b = mouse_sample(12, &event);
            editor.dispatch_pointer_input(SCENE, &mut scene, input, b, event)?;
            assert_eq!(editor.app.workspace.camera.yaw, start);
            assert!(scene.tree.pointer_capture_for_device(a.0, id).is_some());
        }
        editor.dispatch_pointer_input(SCENE, &mut scene, input, (a.0, None), movement)?;
        assert_ne!(editor.app.workspace.camera.yaw, start);
        editor.dispatch_pointer_input(
            SCENE,
            &mut scene,
            input,
            a,
            PointerPhase::Up(button).at(id, point),
        )?;
        assert!(scene.tree.pointer_capture_for_device(a.0, id).is_none());
        Ok(())
    }

    fn asset_inventory(label: &str) -> fret_core::UiValue {
        use fret_core::UiValue;
        UiValue::List(
            (0_u64..160)
                .map(|index| {
                    UiValue::Object(std::sync::Arc::new(
                        [
                            ("id".into(), index.into()),
                            ("label".into(), format!("{label} {index}").into()),
                            ("kind".into(), "Mesh".into()),
                        ]
                        .into(),
                    ))
                })
                .collect(),
        )
    }

    fn mounted_asset_grid() -> Result<(Box<HeadlessEditor>, Box<HostedSurface>)> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        super::super::set_value(
            &mut scene.store,
            "editor.asset_inventory",
            asset_inventory("Test asset"),
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        Ok((editor, scene))
    }

    fn asset_viewport(ui: &HostedSurface, view: NodeId) -> Rect {
        let viewport = ui.tree.scroll_viewport_rect(view).unwrap();
        ui.tree.visual_rect(view, viewport).unwrap()
    }

    fn marquee_quad(ui: &HostedSurface, view: NodeId) -> Option<Rect> {
        let ink = super::super::assets::MARQUEE_INK;
        let area = ui
            .tree
            .visual_rect(view, ui.tree.scroll_viewport_rect(view)?)?;
        let list = ui.draw_list();
        list.commands().iter().find_map(|draw| match draw {
            DrawCmd::SdfQuad {
                bounds,
                fill,
                border_width,
                opacity,
                paint: Some(paint),
            } if *fill == ink.modulate_alpha(0.18)
                && fill.a > 0.0
                && *opacity > 0.0
                && *border_width == fret_render::BorderWidths::all(1.0)
                && list.quad_paint(*paint).is_some_and(|paint| {
                    paint.border_color == ink && paint.border_color.a == 1.0
                })
                && area.contains(
                    bounds.x + bounds.width * 0.5,
                    bounds.y + bounds.height * 0.5,
                ) =>
            {
                Some(*bounds)
            }
            _ => None,
        })
    }

    #[test]
    fn asset_click_range_and_marquee_follow_the_pointer_seat() -> Result<()> {
        use fret_core::{SeatId, UiValue};
        let (mut editor, mut scene) = mounted_asset_grid()?;
        let assets = &editor.app.workspace.assets;
        let view = assets.view;
        let last = assets.grid.lanes() as u64 - 1;
        let seat = SeatId(2);
        let device = InputDeviceId(22);
        let root = scene.root;
        scene.tree.set_pointer_device_seat(device, seat);
        let primary_tile = labelled(&scene, "Test asset 0")?;
        click(&mut editor, SCENE, &mut scene, primary_tile)?;
        let button = PointerButton::Primary;
        let mut gesture = |scene: &mut HostedSurface, start, end| -> Result<()> {
            for (phase, point) in [
                (PointerPhase::Down(button), start),
                (PointerPhase::Up(button), end),
            ] {
                let event = phase.at(PointerId::Mouse, point);
                editor.dispatch_pointer_input(
                    SCENE,
                    scene,
                    frame_input(root, SIZE),
                    mouse_sample(device.0, &event),
                    event,
                )?;
            }
            editor.frame(SCENE, scene, SIZE, Duration::ZERO)?;
            Ok(())
        };
        scene.tree.set_input_modifiers(primary());
        let selection = |ui: &HostedSurface| {
            ui.store
                .get(ui.store.find_path("editor.grid_selection").unwrap())
                .unwrap()
                .clone()
        };
        let tile = center(&scene, labelled(&scene, "Test asset 1")?);
        gesture(&mut scene, tile, tile)?;
        assert_eq!(selection(&scene), UiValue::List([1u64.into()].into()));
        assert_eq!(
            scene
                .store
                .get(scene.store.find_path("editor.active_asset").unwrap()),
            Some(&UiValue::U64(1))
        );
        scene.tree.set_input_modifiers(Default::default());
        scene.tree.set_input_modifiers_for_device(
            root,
            device,
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        let tile = center(&scene, labelled(&scene, "Test asset 3")?);
        gesture(&mut scene, tile, tile)?;
        assert_eq!(
            selection(&scene),
            UiValue::List((1u64..=3).map(UiValue::from).collect())
        );
        let area = asset_viewport(&scene, view);
        let start = [area.x + area.width - 24.0, area.y + 18.0];
        let end = center(&scene, labelled(&scene, &format!("Test asset {last}"))?);
        gesture(&mut scene, start, end)?;
        let grid = &editor.app.workspace.assets.grid;
        assert_eq!(grid.selection_cursor(), Some(&RowKey::Uint(0)));
        assert!(grid.selected().contains(&RowKey::Uint(1)));
        assert_eq!(
            grid.selected().cursor(SeatId::PRIMARY).unwrap().anchor(),
            Some(&RowKey::Uint(0))
        );
        assert_eq!(
            grid.selected().cursor(seat).unwrap().anchor(),
            Some(&RowKey::Uint(last))
        );
        assert_eq!(
            grid.selection_cursor_for_seat(seat),
            Some(&RowKey::Uint(last))
        );
        Ok(())
    }

    #[test]
    fn marquee_cancellation_retires_the_overlay_and_blocks_late_release() -> Result<()> {
        use fret_core::UiValue;
        let (mut editor, mut scene) = mounted_asset_grid()?;
        let view = editor.app.workspace.assets.view;
        let area = asset_viewport(&scene, view);
        let start = [area.x + area.width - 24.0, area.y + 18.0];
        let end = [area.x + 12.0, area.y + 53.0];
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let baseline = UiValue::List([0u64.into()].into());
        let first = labelled(&scene, "Test asset 0")?;
        click(&mut editor, SCENE, &mut scene, first)?;
        assert_eq!(editor.app.workspace.assets.selection_value(), baseline);
        for reason in [
            "Escape",
            "PointerCancel",
            "blur",
            "capture loss",
            "unavailable target",
        ] {
            editor.dispatch(SCENE, &mut scene, PointerPhase::Down(button).at(id, start))?;
            assert!(
                scene
                    .tree
                    .pointer_capture(id)
                    .is_some_and(|capture| capture.target() == view),
                "marquee did not start for {reason}"
            );
            let movement = PointerPhase::Move([end[0] - start[0], end[1] - start[1]]).at(id, end);
            editor.dispatch(SCENE, &mut scene, movement.clone())?;
            assert!(marquee_quad(&scene, view).is_some(), "{reason}");
            match reason {
                "Escape" => {
                    let original = marquee_quad(&scene, view);
                    for event in super::super::ignored_escape_presses() {
                        editor.dispatch(SCENE, &mut scene, event)?;
                        assert!(scene.tree.pointer_capture(id).is_some());
                        assert_eq!(marquee_quad(&scene, view), original);
                    }
                    key(
                        &mut editor,
                        SCENE,
                        &mut scene,
                        KeyCode::Escape,
                        Modifiers::default(),
                    )?;
                }
                "PointerCancel" => {
                    editor.dispatch(SCENE, &mut scene, InputEvent::PointerCancel { id })?;
                }
                "blur" => {
                    editor.dispatch(SCENE, &mut scene, InputEvent::WindowFocus(false))?;
                    editor.dispatch(SCENE, &mut scene, InputEvent::WindowFocus(true))?;
                }
                "capture loss" => {
                    assert!(scene.tree.release_pointer_capture(id, view));
                    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
                }
                _ => {
                    scene.tree.node_mut(view)?.edit_style(|style| {
                        style.display = fret_core::layout::Display::None;
                    })?;
                    editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
                }
            }
            assert!(scene.tree.pointer_capture(id).is_none(), "{reason}");
            assert!(marquee_quad(&scene, view).is_none(), "{reason}");
            editor.dispatch(SCENE, &mut scene, movement)?;
            editor.dispatch(SCENE, &mut scene, PointerPhase::Up(button).at(id, end))?;
            assert_eq!(
                editor.app.workspace.assets.selection_value(),
                baseline,
                "{reason}"
            );
        }
        Ok(())
    }

    #[test]
    fn marquee_tracks_scrolled_content_and_ignores_foreign_release_and_cancel() -> Result<()> {
        use fret_core::UiValue;
        let (mut editor, mut scene) = mounted_asset_grid()?;
        let assets = &editor.app.workspace.assets;
        let view = assets.view;
        let row_height = assets.grid.plan(&[]).tiles()[0].rect().height as f32;
        let lanes = assets.grid.lanes();
        let area = asset_viewport(&scene, view);
        let start = [area.x + area.width - 24.0, area.y + 18.0];
        let end = [area.x + 12.0, area.y + 53.0];
        let id = PointerId::Mouse;
        let button = PointerButton::Primary;
        let input = frame_input(scene.root, SIZE);
        let down = PointerPhase::Down(button).at(id, start);
        let up = PointerPhase::Up(button).at(id, end);
        let a = mouse_sample(11, &down);
        editor.dispatch_pointer_input(SCENE, &mut scene, input, a, down.clone())?;
        assert!(
            scene
                .tree
                .pointer_capture_for_device(a.0, id)
                .is_some_and(|capture| capture.target() == view)
        );
        editor.dispatch_pointer_input(
            SCENE,
            &mut scene,
            input,
            (a.0, None),
            PointerPhase::Move([end[0] - start[0], end[1] - start[1]]).at(id, end),
        )?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let initial = marquee_quad(&scene, view).ok_or("missing marquee")?;
        for event in [
            down,
            PointerPhase::Move([10.0, 45.0]).at(id, [end[0] + 10.0, end[1] + 45.0]),
            up.clone(),
            InputEvent::PointerCancel { id },
        ] {
            let b = mouse_sample(12, &event);
            editor.dispatch_pointer_input(SCENE, &mut scene, input, b, event)?;
            assert!(scene.tree.pointer_capture_for_device(a.0, id).is_some());
            assert!(editor.app.workspace.assets.grid.selected().is_empty());
        }
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert_eq!(marquee_quad(&scene, view), Some(initial));
        let wheel = PointerPhase::Wheel([0.0, row_height], Default::default()).at(id, end);
        let (response, _) =
            editor.dispatch_pointer_input(SCENE, &mut scene, input, (a.0, None), wheel)?;
        assert!(response.consumed);
        assert_eq!(scene.tree.scroll_offset(view)[1], row_height);
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let drawn = marquee_quad(&scene, view).ok_or("missing scrolled marquee")?;
        assert!(
            (initial.y - drawn.y - 18.0).abs() < 0.01,
            "{initial:?} -> {drawn:?}"
        );
        assert!((initial.y + initial.height - drawn.y - drawn.height).abs() < 0.01);
        assert_eq!([drawn.x, drawn.width], [initial.x, initial.width]);

        let (response, _) = editor.dispatch_pointer_input(SCENE, &mut scene, input, a, up)?;
        assert_eq!(response.target, Some(view));
        assert!(response.consumed && !response.suppressed);
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert_eq!(
            editor.app.workspace.assets.selection_value(),
            UiValue::List((0..2 * lanes as u64).map(UiValue::from).collect())
        );
        let endpoint = 2 * lanes as u64 - 1;
        assert_eq!(
            editor.app.workspace.assets.grid.selection_cursor(),
            Some(&RowKey::Uint(endpoint))
        );
        assert_eq!(
            scene
                .store
                .get(scene.store.find_path("editor.active_asset").unwrap()),
            Some(&UiValue::U64(endpoint))
        );
        for index in lanes..3 * lanes {
            let tile = labelled(&scene, &format!("Test asset {index}"))?;
            assert_eq!(
                scene
                    .tree
                    .pseudo_state(tile)
                    .contains(PseudoState::SELECTED),
                index < 2 * lanes,
                "selection paint state of asset {index}"
            );
        }
        let list = scene.draw_list();
        let selected_border = fret_host::session::StudioChromeTokens::dark().accent_text;
        assert!(list.commands().iter().any(|draw| matches!(
            draw,
            DrawCmd::SdfQuad { paint: Some(paint), .. }
                if list.quad_paint(*paint).is_some_and(|p| p.border_color == selected_border)
        )));
        assert!(marquee_quad(&scene, view).is_none());
        Ok(())
    }

    #[test]
    fn asset_grid_scroll_reuses_the_window_until_keys_or_data_change() -> Result<()> {
        let (mut editor, mut scene) = mounted_asset_grid()?;
        let view = editor.app.workspace.assets.view;
        assert!(scene.tree.set_scroll_offset(view, [0.0, 1.0]));
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        let first = labelled(&scene, "Test asset 0")?;
        let occupant = scene.tree.occupant_id(first).unwrap();
        for y in [2.0, 3.0, 4.0] {
            assert!(scene.tree.set_scroll_offset(view, [0.0, y]));
            let workspace = &mut editor.app.workspace;
            let ui = &mut *scene;
            let allocations = allocation_counter::measure(|| {
                workspace
                    .assets
                    .sync(
                        &mut ui.tree,
                        &mut ui.store,
                        &mut ui.controls,
                        &workspace.mount,
                    )
                    .unwrap();
            });
            assert_eq!(allocations.count_total, 0, "scroll offset {y}");
            assert_eq!(ui.tree.occupant_id(first), Some(occupant));
        }
        super::super::set_value(
            &mut scene.store,
            "editor.asset_inventory",
            asset_inventory("Renamed asset"),
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert_eq!(labelled(&scene, "Renamed asset 0")?, first);
        assert!(labelled(&scene, "Test asset 0").is_err());
        assert!(scene.tree.set_scroll_offset(view, [0.0, 210.0]));
        editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        assert!(labelled(&scene, "Renamed asset 0").is_err());
        Ok(())
    }

    #[test]
    fn asset_grid_space_toggle_preserves_a_recycled_selection() -> Result<()> {
        use fret_core::UiValue;

        let (mut editor, mut scene) = mounted_asset_grid()?;
        let first = labelled(&scene, "Test asset 0")?;
        click(&mut editor, SCENE, &mut scene, first)?;
        assert_eq!(
            editor.app.workspace.assets.selection_value(),
            UiValue::List([0_u64.into()].into()),
        );

        let scroll = find(&scene, "assets-scroll")?;
        for _ in 0..3 {
            let [x, y] = scene.tree.scroll_offset(scroll);
            assert!(scene.tree.set_scroll_offset(scroll, [x, y + 122.0]));
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
        }
        assert!(labelled(&scene, "Test asset 0").is_err());
        let listbox = find(&scene, "assets-listbox")?;
        assert_eq!(scene.tree.focused(), Some(listbox));
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Home,
            Default::default(),
        )?;
        let collection = scene.controls.control(listbox).ok_or("asset collection")?;
        let second = scene
            .controls
            .collection(collection)
            .and_then(|collection| collection.highlighted_value())
            .and_then(UiValue::as_u64)
            .ok_or("no highlighted asset")?;
        assert_ne!(second, 0);
        for expected in [vec![0, second], vec![0]] {
            key(
                &mut editor,
                SCENE,
                &mut scene,
                KeyCode::Space,
                Default::default(),
            )?;
            assert_eq!(
                editor.app.workspace.assets.selection_value(),
                UiValue::List(expected.into_iter().map(UiValue::from).collect()),
            );
            assert_eq!(
                editor.app.workspace.assets.grid.selection_cursor(),
                Some(&RowKey::Uint(second))
            );
            assert_eq!(
                scene
                    .store
                    .get(scene.store.find_path("editor.active_asset").unwrap()),
                Some(&UiValue::U64(second))
            );
        }
        Ok(())
    }

    #[test]
    fn asset_grid_keyboard_selection_writes_back_the_full_selection() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let stage = labelled(&scene, "Stage")?;
        let listbox = find(&scene, "assets-listbox")?;
        let stage_key = fret_grid::RowKey::Uint(STAGE.0);
        click(&mut editor, SCENE, &mut scene, stage)?;
        assert_eq!(scene.tree.focused(), Some(listbox));
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Arrow(NavDirection::Down),
            Default::default(),
        )?;
        let active = scene
            .tree
            .semantic_node(listbox)
            .and_then(|node| node.active_descendant)
            .ok_or("missing active asset after ArrowDown")?;
        assert_ne!(active, stage);
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Space,
            Default::default(),
        )?;
        let grid = &editor.app.workspace.assets.grid;
        assert_eq!(grid.selected().iter().count(), 2);
        assert!(grid.selected().contains(&stage_key));
        assert!(
            scene
                .tree
                .pseudo_state(active)
                .contains(fret_core::PseudoState::SELECTED)
        );

        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Space,
            Default::default(),
        )?;
        let grid = &editor.app.workspace.assets.grid;
        assert_eq!(grid.selected().iter().count(), 1);
        assert!(grid.selected().contains(&stage_key));
        assert!(
            !scene
                .tree
                .pseudo_state(active)
                .contains(fret_core::PseudoState::SELECTED)
        );
        Ok(())
    }

    #[test]
    fn inspector_numeric_accessibility_actions_are_undoable() -> Result<()> {
        use accesskit::{Action, ActionData, ActionRequest, TreeId};
        use fret_a11y::{Accessibility, GraftTarget};

        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let state = |editor: &HeadlessEditor| {
            let document = &editor.app.workspace.document;
            (document.targets.objects[0].size, document.history.cursor())
        };
        let (initial, _) = state(&editor);
        for (index, (action, data, expected)) in [
            (Action::Increment, None, initial + 0.01),
            (Action::SetValue, Some(ActionData::NumericValue(1.75)), 1.75),
            (Action::Decrement, None, 1.74),
        ]
        .into_iter()
        .enumerate()
        {
            let input = field(&scene, "Size", "input")?;
            let _ = bridge.update(
                &scene.tree,
                scene.root,
                &mut editor.text,
                GraftTarget::new(TreeId::ROOT, 1.0),
            );
            let target_node = bridge
                .published_id(input)
                .ok_or("Inspector input absent in AccessKit")?;
            assert!(
                scene.accessibility_action(
                    SCENE,
                    editor.app.as_mut(),
                    &bridge,
                    ActionRequest {
                        action,
                        target_tree: TreeId::ROOT,
                        target_node,
                        data,
                    }
                ),
                "{action:?}"
            );
            scene.settle_input_with_app(
                editor.app.as_mut(),
                &mut Default::default(),
                (HostWindowId::PRIMARY, SCENE),
                None,
                &mut InputResponse::default(),
                &mut editor.text,
            );
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            let (value, cursor) = state(&editor);
            assert!((value - expected).abs() < 1e-6, "{action:?}: {value}");
            assert_eq!(cursor, index + 1);
        }

        for expected in [1.75, initial + 0.01, initial] {
            key(
                &mut editor,
                SCENE,
                &mut scene,
                KeyCode::Character("z".into()),
                primary(),
            )?;
            assert!((state(&editor).0 - expected).abs() < 1e-6);
        }
        assert_eq!(state(&editor).1, 0);
        Ok(())
    }

    #[test]
    fn outliner_drag_hover_expands_after_500_ms_of_dwell() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(1_200))?;
        let row = |editor: &HeadlessEditor, key| {
            editor
                .app
                .workspace
                .hierarchy
                .row(key)
                .ok_or("Outliner row")
        };
        let expanded = |editor: &HeadlessEditor| {
            editor
                .app
                .workspace
                .hierarchy
                .view()
                .row(&RowKey::Uint(10).focus_key())
                .unwrap()
                .expanded()
        };
        let fold = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(10), "trigger")
            .ok_or("Disclosure")?;
        click(&mut editor, SCENE, &mut scene, fold)?;
        assert!(!expanded(&editor));

        let start = center(&scene, row(&editor, 1)?);
        let target = row(&editor, 10)?;
        let end = center(&scene, target);
        point(
            &mut editor,
            SCENE,
            &mut scene,
            PointerPhase::Down(PointerButton::Primary),
            start,
        )?;
        point(
            &mut editor,
            SCENE,
            &mut scene,
            PointerPhase::Move([end[0] - start[0], end[1] - start[1]]),
            end,
        )?;
        assert_eq!(
            scene.tree.drag_over(),
            Some((target, fret_core::input::DropZone::Inside))
        );
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(499))?;
        assert!(!expanded(&editor));
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(1))?;
        assert!(expanded(&editor));
        let input = frame_input(scene.root, SIZE);
        editor.dispatch_input(
            SCENE,
            &mut scene,
            input,
            PointerPhase::Up(PointerButton::Primary).at(PointerId::Mouse, end),
        )?;
        assert_eq!(
            editor.app.workspace.document.targets.objects[1].parent,
            Some(10)
        );
        assert_eq!(editor.app.workspace.document.history.undo_len(), 1);
        Ok(())
    }

    #[test]
    fn workbench_workflow() -> Result<()> {
        run_workbench_workflow()
    }

    #[test]
    fn workbench_outliner_range_selection() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        outliner_workflow(&mut editor, &mut scene)?;
        let extended = [TargetId(0), TargetId(1), TargetId(2)];
        let single = [TargetId(3)];
        for (shift, expected) in [(true, extended.as_slice()), (false, single.as_slice())] {
            key(
                &mut editor,
                SCENE,
                &mut scene,
                KeyCode::Arrow(NavDirection::Down),
                Modifiers {
                    shift,
                    ..Default::default()
                },
            )?;
            assert_eq!(editor.app.workspace.selected.as_slice(), expected);
        }
        Ok(())
    }

    fn run_workbench_workflow() -> Result<()> {
        let (mut editor, mut scene, mut logs, mut preview) = HeadlessEditor::new()?;
        outliner_workflow(&mut editor, &mut scene)?;
        inspector_workflow(&mut editor, &mut scene)?;
        asset_transfer(&mut editor, &mut scene, &mut preview)?;
        command_and_diagnostics_workflow(&mut editor, &mut scene, &mut logs)
    }

    fn outliner_workflow(editor: &mut HeadlessEditor, scene: &mut HostedSurface) -> Result<()> {
        keyed_click(editor, SCENE, scene, "outline-search")?;
        enter(editor, SCENE, scene, "Sector 0001")?;
        assert_eq!(
            editor.app.workspace.hierarchy.view().visible_keys().count(),
            1
        );
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .ok_or("Missing row text")?;
        let Some(fret_core::NodeKind::RichText(highlight)) = scene.tree.kind(label) else {
            return Err("Filtered row is missing highlight spans".into());
        };
        assert_eq!(highlight.text().as_str(), "Sector 0001");
        assert!(!highlight.spans().is_empty());
        click(editor, SCENE, scene, label)?;
        key(
            editor,
            SCENE,
            scene,
            KeyCode::Function(2),
            Default::default(),
        )?;
        assert_eq!(scene.tree.focused(), Some(labelled(scene, "Object name")?));
        enter(editor, SCENE, scene, "Hero sector")?;
        assert_eq!(
            editor.app.workspace.document.targets.objects[0].name,
            "Hero sector"
        );
        keyed_click(editor, SCENE, scene, "outline-search")?;
        key(
            editor,
            SCENE,
            scene,
            KeyCode::Character("a".into()),
            primary(),
        )?;
        key(editor, SCENE, scene, KeyCode::Backspace, Default::default())?;
        assert!(editor.app.workspace.hierarchy.view().visible_keys().count() > 1);
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .ok_or("Missing restored row text")?;
        let Some(fret_core::NodeKind::RichText(restored)) = scene.tree.kind(label) else {
            return Err("Search cleanup changed the row template".into());
        };
        assert!(
            restored
                .spans()
                .iter()
                .all(|span| span.color().is_none() && span.weight().is_none())
        );
        click(editor, SCENE, scene, label)?;
        assert_eq!(
            scene.tree.focused(),
            Some(editor.app.workspace.hierarchy.outline)
        );
        let stroke = KeyStroke::logical(
            KeyCode::Arrow(NavDirection::Down),
            Modifiers {
                shift: true,
                ..Default::default()
            },
        );
        let (response, _) = editor.dispatch(
            SCENE,
            scene,
            InputEvent::KeyDown {
                stroke: stroke.clone(),
                repeat: false,
            },
        )?;
        assert!(response.consumed);
        let hierarchy = &editor.app.workspace.hierarchy;
        assert_eq!(hierarchy.active_key(&scene.tree), Some(&RowKey::Uint(1)));
        for index in [0, 1] {
            let row = hierarchy.row(index).ok_or("Range row is missing")?;
            assert!(scene.tree.pseudo_state(row).contains(PseudoState::SELECTED));
        }
        assert_eq!(editor.app.workspace.selected, [TargetId(0), TargetId(1)]);
        assert_eq!(editor.app.workspace.active, 1);
        editor.dispatch(SCENE, scene, InputEvent::KeyUp { stroke })?;

        Ok(())
    }

    fn inspector_workflow(editor: &mut HeadlessEditor, scene: &mut HostedSurface) -> Result<()> {
        let size_pair = |editor: &HeadlessEditor| {
            [0, 1].map(|i| editor.app.workspace.document.targets.objects[i].size)
        };
        let before = size_pair(editor);
        let input = field(scene, "Size", "input")?;
        assert_eq!(
            scene
                .tree
                .semantic_node(input)
                .and_then(|node| node.placeholder)
                .as_deref(),
            Some("—")
        );
        let handle = field(scene, "Size", "handle")?;
        let p = center(scene, handle);
        point(
            editor,
            SCENE,
            scene,
            PointerPhase::Down(PointerButton::Primary),
            p,
        )?;
        let q = [p[0] + 16.0, p[1]];
        point(editor, SCENE, scene, PointerPhase::Move([16.0, 0.0]), q)?;
        point(
            editor,
            SCENE,
            scene,
            PointerPhase::Up(PointerButton::Primary),
            q,
        )?;
        let [a, b] = size_pair(editor);
        let [initial_a, initial_b] = before;
        assert!(a > initial_a && b > initial_b);
        assert!(((a - initial_a) - (b - initial_b)).abs() < 1e-6);

        let add = labelled(scene, "Add list item")?;
        click(editor, SCENE, scene, add)?;
        for object in &editor.app.workspace.document.targets.objects[..2] {
            assert_eq!(
                object
                    .get_field(model::LOD_DISTANCES)
                    .and_then(|v| v.as_list().map(<[_]>::len)),
                Some(3)
            );
        }
        let add = labelled(scene, "Add map entry")?;
        click(editor, SCENE, scene, add)?;
        let draft = find(scene, "map-key-edit")?;
        click(editor, SCENE, scene, draft)?;
        enter(editor, SCENE, scene, "surface")?;
        for object in &editor.app.workspace.document.targets.objects[..2] {
            assert!(
                object
                    .get_field(model::METADATA)
                    .is_some_and(|v| v.as_object().is_some_and(|map| map.contains_key("surface")))
            );
        }

        let tints = |editor: &HeadlessEditor| {
            [0, 1].map(|i| editor.app.workspace.document.targets.objects[i].tint)
        };
        let before_tint = tints(editor);
        let trigger = super::super::color_trigger(scene)?;
        click(editor, SCENE, scene, trigger)?;
        let panel = find(scene, "color-picker-panel")?;
        assert!(scene.tree.layers().contains(panel));
        editor.frame(SCENE, scene, SIZE, Duration::from_millis(200))?;
        let control = labelled(scene, "OKHSL")?;
        click(editor, SCENE, scene, control)?;
        let control = labelled(scene, "Exposure in stops")?;
        click(editor, SCENE, scene, control)?;
        enter(editor, SCENE, scene, "3")?;
        for tint in tints(editor) {
            assert!(tint.r.max(tint.g).max(tint.b) > 1.0);
        }
        let control = labelled(scene, "Close color picker")?;
        click(editor, SCENE, scene, control)?;
        key(
            editor,
            SCENE,
            scene,
            KeyCode::Character("z".into()),
            primary(),
        )?;
        assert_eq!(tints(editor), before_tint);

        Ok(())
    }

    fn asset_transfer(
        editor: &mut HeadlessEditor,
        scene: &mut HostedSurface,
        preview: &mut HostedSurface,
    ) -> Result<()> {
        let asset = labelled(scene, "Stage")?;
        let p = center(scene, asset);
        point(
            editor,
            SCENE,
            scene,
            PointerPhase::Down(PointerButton::Primary),
            p,
        )?;
        point(
            editor,
            SCENE,
            scene,
            PointerPhase::Move([12.0, 0.0]),
            [p[0] + 12.0, p[1]],
        )?;
        let key = scene
            .tree
            .drag_session()
            .ok_or("Asset drag did not start")?
            .pointer_sequence();
        let (handoff, session) = scene
            .tree
            .take_transfer_drag(key)
            .ok_or("Asset drag could not detach")?;
        assert_eq!(session.payload().handles().as_slice(), [STAGE.0]);
        editor.frame(PREVIEW, preview, [432, 400], Duration::ZERO)?;
        let asset_target = editor.app.preview.trigger;
        let p = center(preview, asset_target);
        assert!(
            preview
                .tree
                .resume_transfer_drag(preview.root, handoff, session, p)
                .is_ok()
        );
        let phase = PointerPhase::Up(key.button);
        let mut response =
            preview
                .tree
                .dispatch_transfer_drag(preview.root, key, phase, p, Default::default());
        let event = phase.at(key.pointer, p);
        preview.settle_input_with_app(
            editor.app.as_mut(),
            &mut Default::default(),
            (HostWindowId::PRIMARY, PREVIEW),
            Some(&event),
            &mut response,
            &mut editor.text,
        );
        assert!(response.consumed && !response.suppressed);
        editor.frame(PREVIEW, preview, [432, 400], Duration::ZERO)?;
        let workspace = &editor.app.workspace;
        let asset = workspace
            .studio
            .catalog
            .by_reference(&workspace.document.targets.preview.mesh)
            .ok_or("Preview mesh is missing from the asset catalog")?;
        assert_eq!(asset.id, STAGE);

        Ok(())
    }

    fn command_and_diagnostics_workflow(
        editor: &mut HeadlessEditor,
        scene: &mut HostedSurface,
        logs: &mut HostedSurface,
    ) -> Result<()> {
        let commands = palette(editor, scene, "Log Console")?;
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, HostCommand::Show(CONSOLE)))
        );
        let panel = editor.app.console.rows.panel;
        let p = center(logs, panel);
        point(
            editor,
            CONSOLE,
            logs,
            PointerPhase::Wheel([0.0, -120.0], Default::default()),
            p,
        )?;
        keyed_click(editor, CONSOLE, logs, "append")?;
        let unread = labelled(logs, "1 new")?;
        click(editor, CONSOLE, logs, unread)?;
        assert!(labelled(logs, "1 new").is_err());

        palette(editor, scene, "Inspect UI")?;
        assert!(editor.app.workspace.diagnostics.tools.is_open());
        use fret_core::semantics::SemanticsFlags;
        use fret_devtools::DevToolsView;
        keyed_click(editor, SCENE, scene, "show_elements")?;
        for view in [
            DevToolsView::Style,
            DevToolsView::Store,
            DevToolsView::Events,
        ] {
            key(editor, SCENE, scene, KeyCode::Tab, Default::default())?;
            key(editor, SCENE, scene, KeyCode::Enter, Default::default())?;
            let tools = &editor.app.workspace.diagnostics.tools;
            assert_eq!(tools.view(), Some(view));
            let parts = tools.parts().unwrap();
            for pane in DevToolsView::ALL {
                assert_eq!(
                    scene
                        .tree
                        .semantic_flags(parts.pane(pane))
                        .contains(SemanticsFlags::HIDDEN),
                    pane != view
                );
            }
        }
        assert_eq!(
            editor.app.workspace.diagnostics.tools.view(),
            Some(DevToolsView::Events)
        );
        let tap = editor
            .app
            .workspace
            .diagnostics
            .tools
            .event_tap()
            .ok_or("DevTools event tap is closed")?;
        use fret_devtools::EventFilter;
        for filter in [
            EventFilter::Input,
            EventFilter::Routing,
            EventFilter::Action,
        ] {
            assert!(tap.records(filter).next().is_some(), "{filter:?}");
        }
        Ok(())
    }

    fn palette(
        editor: &mut HeadlessEditor,
        scene: &mut HostedSurface,
        command: &str,
    ) -> Result<Vec<HostCommand>> {
        open_palette(editor, scene)?;
        submit_palette(editor, scene, command)
    }

    fn submit_palette(
        editor: &mut HeadlessEditor,
        scene: &mut HostedSurface,
        command: &str,
    ) -> Result<Vec<HostCommand>> {
        let panel = super::super::palette::panel(scene).ok_or("Missing palette panel")?;
        assert!(scene.tree.layers().contains(panel));
        assert!(
            !scene
                .tree
                .pseudo_state(panel)
                .contains(PseudoState::EXITING)
        );
        editor.frame(SCENE, scene, SIZE, Duration::from_millis(150))?;
        let search = palette_search(scene)?;
        assert_eq!(scene.tree.focused(), Some(search));
        let commands = enter(editor, SCENE, scene, command)?;
        assert!(
            scene.tree.layer_surface(panel).is_none()
                || scene
                    .tree
                    .pseudo_state(panel)
                    .contains(PseudoState::EXITING)
        );
        Ok(commands)
    }

    fn open_palette(editor: &mut HeadlessEditor, scene: &mut HostedSurface) -> Result<()> {
        let mut modifiers = scene.tree.shortcut_platform().primary_modifiers();
        modifiers.shift = true;
        key(
            editor,
            SCENE,
            scene,
            KeyCode::Character("p".into()),
            modifiers,
        )?;
        Ok(())
    }

    fn palette_search(scene: &HostedSurface) -> Result<NodeId> {
        super::super::palette::control(scene)
            .and_then(|state| state.part(fret_base::PartId("input")))
            .ok_or_else(|| "Missing palette query".into())
    }

    #[test]
    fn open_palette_tracks_cross_panel_undo_while_preserving_query_and_cursor() -> Result<()> {
        use super::super::{get_str, palette};
        let (mut editor, mut scene, _, mut preview) = HeadlessEditor::new()?;
        editor.app.workspace.document.toggle_visibility(0)?;
        open_palette(&mut editor, &mut scene)?;
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(150))?;
        editor.dispatch(SCENE, &mut scene, InputEvent::TextCommit("o".into()))?;
        let control = scene
            .controls
            .control(palette::control(&scene).unwrap().node())
            .unwrap();
        let active = |ui: &HostedSurface| {
            ui.controls
                .collection(control)
                .unwrap()
                .highlighted_row_key()
                .cloned()
        };
        let row_label = |ui: &HostedSurface, key: &fret_base::RowKey| {
            let fret_base::RowKey::Uint(id) = key else {
                return None;
            };
            ui.store
                .get(ui.store.find_path("editor.palette_rows").unwrap())
                .unwrap()
                .as_list()
                .unwrap()
                .iter()
                .filter_map(|item| item.as_object())
                .find(|row| row["id"].as_u64() == Some(*id))
                .and_then(|row| row["label"].as_str())
                .map(str::to_owned)
        };
        let mut cursor = None;
        for _ in 0..4 {
            key(
                &mut editor,
                SCENE,
                &mut scene,
                KeyCode::Arrow(NavDirection::Down),
                Default::default(),
            )?;
            let candidate = active(&scene).ok_or("Palette has no active command")?;
            let label = row_label(&scene, &candidate);
            if !matches!(label.as_deref(), Some("Undo" | "Redo")) {
                cursor = Some(candidate);
                break;
            }
        }
        let cursor = cursor.ok_or("Palette has no non-history command for query 'o'")?;
        let disabled = |ui: &HostedSurface, label: &str| {
            ui.store
                .get(ui.store.find_path("editor.palette_rows").unwrap())
                .unwrap()
                .as_list()
                .unwrap()
                .iter()
                .filter_map(|item| item.as_object())
                .find(|row| row["label"].as_str() == Some(label))
                .unwrap()["disabled"]
                .as_bool()
                .unwrap()
        };
        assert!(!disabled(&scene, "Undo") && disabled(&scene, "Redo"));
        for (letter, undone) in [("z", true), ("y", false)] {
            dispatch_key_down(
                &mut editor,
                PREVIEW,
                &mut preview,
                KeyCode::Character(letter.into()),
                primary(),
            )?;
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            assert_eq!(disabled(&scene, "Undo"), undone);
            assert_eq!(disabled(&scene, "Redo"), !undone);
            assert_eq!(get_str(&scene.store, "editor.palette_query"), Some("o"));
            assert_eq!(active(&scene).as_ref(), Some(&cursor));
        }
        Ok(())
    }

    #[test]
    fn palette_reopen_reverses_exit_and_routes_only_to_the_new_target() -> Result<()> {
        use fret_core::{ChangeSource, CommandDescriptor, EventKind, SeatId, UiAction, UiValue};

        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let [first, second] =
            [0, 1].map(|index| editor.app.workspace.hierarchy.row(index).unwrap());
        let panel = super::super::palette::panel(&scene).ok_or("Missing palette panel")?;
        let search = palette_search(&scene)?;
        let action = scene
            .store
            .action_interner_mut()
            .intern("test.inspect_target");
        scene.tree.commands_mut().register(
            CommandDescriptor::new(action, "Check target").with_argument_resolver(
                move |_, context| match context.target() {
                    target if target == first => Some(UiValue::I64(0)),
                    target if target == second => Some(UiValue::I64(1)),
                    _ => None,
                },
            ),
        );
        assert!(scene.tree.set_focus_in(scene.root, first));
        open_palette(&mut editor, &mut scene)?;
        let first_context = scene
            .tree
            .layer_command_context(panel, SeatId::PRIMARY)
            .unwrap()
            .clone();
        assert_eq!(first_context.target(), first);
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(150))?;
        let exit_end = scene
            .store
            .action_interner_mut()
            .intern("test.palette_exit_end");
        scene
            .tree
            .set_event_actions(panel, &[(EventKind::AnimationEnd, exit_end)]);
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Escape,
            Modifiers::default(),
        )?;
        let exit_epoch = scene.tree.transition_epoch(panel).unwrap();
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(45))?;
        assert!(scene.tree.set_focus_in(scene.root, second));
        let exiting_opacity = scene.tree.style(panel).unwrap().opacity;
        assert!(exiting_opacity > 0.0 && exiting_opacity < 1.0);
        assert!(
            scene
                .tree
                .pseudo_state(panel)
                .contains(PseudoState::EXITING)
        );

        open_palette(&mut editor, &mut scene)?;
        assert_eq!(
            scene
                .tree
                .layer_command_context(panel, SeatId::PRIMARY)
                .unwrap()
                .target(),
            second
        );
        assert!(!scene.tree.execute_overlay_command(
            panel,
            action,
            &first_context,
            None,
            ChangeSource::Keyboard
        ));
        assert_eq!(scene.tree.focused(), Some(search));
        assert!(
            !scene
                .tree
                .pseudo_state(panel)
                .contains(PseudoState::EXITING)
        );
        assert_ne!(scene.tree.transition_epoch(panel), Some(exit_epoch));
        assert!((scene.tree.style(panel).unwrap().opacity - exiting_opacity).abs() < 0.001);
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(65))?;
        assert_eq!(scene.tree.layer_surface(panel), Some(scene.root));
        assert!(scene.tree.style(panel).unwrap().opacity > exiting_opacity);
        assert!(!scene.tree.pending_actions().iter().any(|event| {
            matches!(event, UiAction::Trigger { action, .. } if *action == exit_end)
        }));

        editor.dispatch(
            SCENE,
            &mut scene,
            InputEvent::TextCommit("Check target".into()),
        )?;
        let submit = InputEvent::KeyDown {
            stroke: KeyStroke::logical(KeyCode::Enter, Modifiers::default()),
            repeat: false,
        };
        assert!(
            scene
                .controls
                .dispatch(
                    &mut scene.tree,
                    &mut scene.store,
                    scene.root,
                    submit,
                    Default::default()
                )
                .consumed
        );
        scene
            .store
            .resolve_authored_events(&mut scene.tree, |_, _, _| false);
        let submitted: Vec<_> = scene.tree.drain_actions().collect();
        let select_id = scene
            .store
            .action_interner_mut()
            .intern("editor.palette_select");
        let submit_id = scene
            .store
            .action_interner_mut()
            .intern("editor.palette_submit");
        let [submission] = submitted
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    UiAction::Trigger { action, .. }
                        if *action == select_id || *action == submit_id
                )
            })
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        assert!(super::super::palette::handle(
            &mut scene,
            submission,
            &editor.app.workspace.studio.commands
        ));
        let [invocation] = scene.tree.drain_actions().filter(|event| {
                matches!(event, UiAction::Trigger { action: emitted, .. } if *emitted == action)
            }).collect::<Vec<_>>().try_into().unwrap();
        assert!(
            matches!(invocation, UiAction::Trigger { source, payload: Some(UiValue::I64(1)), command_context: Some(context), .. }
                if source == second && context.target() == second)
        );
        Ok(())
    }

    #[test]
    fn workbench_docking() -> Result<()> {
        dock_workflow()
    }

    #[test]
    fn editor_workspace_document_round_trips_external_keys() -> Result<()> {
        let (mut original, items) = editor_workspace(None)?;
        let docking::PaneItems {
            scene,
            console,
            preview,
        } = items;
        let (mut dock, keys) = docking::read_document(&original.snapshot_workspace()?)?;
        let mut chrome = DockChromeState::new();
        let bounds = LogicalRect::new(0.0, 0.0, f64::from(SIZE[0]), f64::from(SIZE[1]))?;
        let initial = dock_frame(&dock, &mut chrome, bounds)?;
        assert_eq!(docking::presented_floating(&initial, scene), Some(false));
        assert_eq!(docking::presented_floating(&initial, console), None);

        let loc = dock.item_location(preview).ok_or("Preview missing")?;
        dock.float_source(
            DragSource::Tab {
                tabs: loc.node,
                key: TabKey::Item(preview),
            },
            docking::SURFACE,
            LogicalRect::new(140.0, 90.0, 420.0, 300.0)?,
            None,
        )?;
        dock.activate_item(console)?;
        let changed = dock_frame(&dock, &mut chrome, bounds)?;
        let floating =
            docking::contained_frame(&changed, preview).ok_or("Preview did not float")?;
        assert_eq!(docking::presented_floating(&changed, scene), None);
        assert_eq!(docking::presented_floating(&changed, console), Some(false));

        let json = dock
            .save_document(&keys, None)?
            .to_json_pretty()?
            .into_bytes();
        let (mut restored_host, restored_items) = editor_workspace(Some(&json))?;
        let (restored_dock, restored_keys) =
            docking::read_document(&restored_host.snapshot_workspace()?)?;
        assert_eq!(
            restored_keys.id_of(&ExternalKey::from("scene")),
            Some(restored_items.scene)
        );
        assert_eq!(
            restored_keys.id_of(&ExternalKey::from("console")),
            Some(restored_items.console)
        );
        assert_eq!(
            restored_keys.id_of(&ExternalKey::from("preview")),
            Some(restored_items.preview)
        );

        let mut restored_chrome = DockChromeState::new();
        let settled = dock_frame(&restored_dock, &mut restored_chrome, bounds)?;
        assert_eq!(
            docking::presented_floating(&settled, restored_items.scene),
            None
        );
        assert_eq!(
            docking::presented_floating(&settled, restored_items.console),
            Some(false)
        );
        assert!(docking::shares_tab_group(
            &settled,
            restored_items.scene,
            restored_items.console
        ));
        let restored_float = docking::contained_frame(&settled, restored_items.preview)
            .ok_or("Preview was not restored as a float")?;
        assert_eq!(restored_float.outer_bounds, floating.outer_bounds);
        Ok(())
    }

    #[test]
    fn unavailable_plugin_does_not_prevent_workspace_restore() -> Result<()> {
        let (mut original, _) = editor_workspace(None)?;
        let json = String::from_utf8(original.snapshot_workspace()?)?;
        let plugin = json.replace("\"console\"", "\"missing_plugin\"");
        let (mut restored, _) = editor_workspace(Some(plugin.as_bytes()))?;
        let (before, _) = docking::read_document(&restored.snapshot_workspace()?)?;
        assert_eq!(before.all_items().len(), 2);
        restored.prepare_show(&mut (), CONSOLE)?;
        let (after, _) = docking::read_document(&restored.snapshot_workspace()?)?;
        assert_eq!(after.all_items().len(), 3);
        let no_scene = json.replace("\"scene\"", "\"missing_scene\"");
        assert!(editor_workspace(Some(no_scene.as_bytes())).is_err());
        Ok(())
    }

    #[test]
    fn closed_optional_panes_round_trip_and_show_by_stable_key() -> Result<()> {
        for closed in [vec![CONSOLE], vec![PREVIEW], vec![CONSOLE, PREVIEW]] {
            let (mut original, items) = editor_workspace(None)?;
            let (mut dock, keys) = docking::read_document(&original.snapshot_workspace()?)?;
            for &pane in &closed {
                assert!(dock.remove_item(if pane == CONSOLE {
                    items.console
                } else {
                    items.preview
                })?);
            }
            let json = dock.save_document(&keys, None)?.to_json_pretty()?;
            let (mut restored, _) = editor_workspace(Some(json.as_bytes()))?;
            let (before, _) = docking::read_document(&restored.snapshot_workspace()?)?;
            assert_eq!(before.all_items().len(), 3 - closed.len());
            for pane in closed {
                restored.prepare_show(&mut (), pane)?;
            }
            let (after, keys) = docking::read_document(&restored.snapshot_workspace()?)?;
            for key in ["scene", "preview", "console"] {
                assert!(
                    after
                        .item_location(keys.id_of(&ExternalKey::from(key)).unwrap())
                        .is_some()
                );
            }
        }
        Ok(())
    }

    #[test]
    fn keyboard_delete_after_property_edit_restores_subtree_then_property() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let label = editor
            .app
            .workspace
            .hierarchy
            .row_part(&RowKey::Uint(0), "label")
            .ok_or("Missing sector")?;
        click(&mut editor, SCENE, &mut scene, label)?;
        let before = editor.app.workspace.document.targets.objects[1].visible;
        assert!(editor.app.workspace.document.toggle_visibility(1)?);
        key(
            &mut editor,
            SCENE,
            &mut scene,
            KeyCode::Delete,
            Default::default(),
        )?;
        let workspace = &mut editor.app.workspace;
        assert!(!workspace.document.targets.objects[0].alive);
        assert!(!workspace.document.targets.objects[1].alive);
        assert_eq!(workspace.document.history.undo_len(), 2);
        assert!(workspace.replay(&mut scene, super::super::HistoryDirection::Undo)?);
        assert!(workspace.document.targets.objects[1].alive);
        assert_ne!(workspace.document.targets.objects[1].visible, before);
        assert!(workspace.replay(&mut scene, super::super::HistoryDirection::Undo)?);
        assert_eq!(workspace.document.targets.objects[1].visible, before);
        assert!(!workspace.document.history.is_dirty());
        for _ in 0..2 {
            assert!(workspace.replay(&mut scene, super::super::HistoryDirection::Redo)?);
        }
        assert!(!workspace.document.targets.objects[1].alive);
        Ok(())
    }

    fn editor_workspace(json: Option<&[u8]>) -> Result<(HostSession, docking::PaneItems)> {
        use fret_core::behaviors::KeepLifecycle;

        let pane = || {
            let mut tree = fret_core::UiTree::new();
            let root = tree.spawn(fret_core::NodeKind::Box, fret_core::NodeStyle::default());
            HostedSurface::new(tree, fret_data::DataStore::new(), Default::default(), root)
        };
        let host = fret_host::AppHost::new(config("Fret Editor", SIZE), pane())
            .with_tab(CONSOLE, pane(), KeepLifecycle::Keep)
            .with_tab(PREVIEW, pane(), KeepLifecycle::Keep);
        let (host, items) = docking::with_workspace(host, json)?;
        let mut session = host.into_session()?;
        assert!(session.surface_mut(CONSOLE).is_some());
        assert!(session.surface_mut(PREVIEW).is_some());
        Ok((session, items))
    }

    fn dock_workflow() -> Result<()> {
        let (mut editor, mut scene_ui, mut logs, _) = HeadlessEditor::new()?;
        let (mut workspace, items) = editor_workspace(None)?;
        let docking::PaneItems {
            scene,
            console,
            preview,
        } = items;
        editor.app.dock_items = Some(items);
        let (mut dock, _keys) = docking::read_document(&workspace.snapshot_workspace()?)?;
        let mut chrome = DockChromeState::new();
        let mut input = DockInputController::new();
        let metrics = StaticMetrics::default();
        let bounds = LogicalRect::new(0.0, 0.0, f64::from(SIZE[0]), f64::from(SIZE[1]))?;
        let initial = dock_frame(&dock, &mut chrome, bounds)?;
        assert_eq!(docking::presented_floating(&initial, scene), Some(false));
        assert_eq!(docking::presented_floating(&initial, console), None);
        let start = tab_center(&initial, console)?;
        let scene_center = dock_center(
            initial
                .layout()
                .all_panes()
                .next()
                .ok_or("Scene pane missing")?
                .layout_bounds,
        )?;

        // Candidate solve with shifted bounds does not invalidate committed hit geometry.
        let mut alt_chrome = DockChromeState::new();
        let _uncommitted = dock_frame(
            &dock,
            &mut alt_chrome,
            LogicalRect::new(250.0, 0.0, 1030.0, 760.0)?,
        )?;

        input.pointer_down(
            &mut dock,
            &mut chrome,
            &initial,
            start,
            PointerButton::Primary,
            PointerClearance::Unobstructed,
            &metrics,
        )?;
        input.pointer_move(
            &mut dock,
            &mut chrome,
            &initial,
            scene_center,
            DragModifiers::default(),
            Duration::from_millis(16),
            &metrics,
        )?;
        let drag = dock_frame(&dock, &mut chrome, bounds)?;
        assert!(drag.layout().overlay.is_some());
        assert!(input.has_active_gesture(&dock));
        assert!(input.cancel(&mut dock, &mut chrome));
        input.pointer_up(
            &mut dock,
            &mut chrome,
            &initial,
            scene_center,
            PointerButton::Primary,
            &metrics,
        )?;
        let canceled = dock_frame(&dock, &mut chrome, bounds)?;
        assert!(!input.has_active_gesture(&dock));
        assert!(canceled.layout().overlay.is_none());
        assert_eq!(canceled.layout().all_splitters().count(), 0);

        let start = tab_center(&canceled, console)?;
        input.pointer_down(
            &mut dock,
            &mut chrome,
            &canceled,
            start,
            PointerButton::Primary,
            PointerClearance::Unobstructed,
            &metrics,
        )?;
        input.pointer_move(
            &mut dock,
            &mut chrome,
            &canceled,
            scene_center,
            DragModifiers::default(),
            Duration::from_millis(32),
            &metrics,
        )?;
        let drag = dock_frame(&dock, &mut chrome, bounds)?;
        let right = dock_center(
            drag.layout()
                .overlay
                .as_ref()
                .ok_or("Drag overlay missing")?
                .guide_clusters
                .iter()
                .flat_map(|cluster| &cluster.buttons)
                .find(|button| button.zone == DropZone::Right)
                .ok_or("Right split guide missing")?
                .bounds,
        )?;
        input.pointer_move(
            &mut dock,
            &mut chrome,
            &drag,
            right,
            DragModifiers::default(),
            Duration::from_millis(48),
            &metrics,
        )?;
        let _ = dock_frame(&dock, &mut chrome, bounds)?;
        input.pointer_up(
            &mut dock,
            &mut chrome,
            &drag,
            right,
            PointerButton::Primary,
            &metrics,
        )?;
        let split = dock_frame(&dock, &mut chrome, bounds)?;
        assert_eq!(split.layout().all_splitters().count(), 1);
        assert_eq!(docking::presented_floating(&split, scene), Some(false));
        assert_eq!(docking::presented_floating(&split, console), Some(false));

        editor.app.dock_presented(PRIMARY, &split);
        assert!(
            keyed_click(&mut editor, CONSOLE, &mut logs, "console_window")?
                .iter()
                .any(|command| matches!(command, HostCommand::FloatPane(CONSOLE)))
        );
        editor.app.console.rows.offset = 1_250.0;
        let console_loc = dock.item_location(console).ok_or("Console missing")?;
        let console_source = if console_loc.tab_index.is_some() {
            DragSource::Tab {
                tabs: console_loc.node,
                key: TabKey::Item(console),
            }
        } else {
            DragSource::Pane(console_loc.node)
        };
        let _fl_id = dock.float_source(
            console_source,
            docking::SURFACE,
            LogicalRect::new(160.0, 100.0, 480.0, 320.0)?,
            None,
        )?;
        let floating = dock_frame(&dock, &mut chrome, bounds)?;
        assert_eq!(floating.layout().contained.len(), 1);
        assert_eq!(docking::presented_floating(&floating, console), Some(true));
        assert_eq!(docking::presented_floating(&floating, scene), Some(false));
        editor.app.dock_presented(PRIMARY, &floating);
        let float_pane = floating
            .layout()
            .all_panes()
            .find(|pane| pane.item == console)
            .ok_or("Floating console missing")?
            .layout_bounds;
        editor.frame(
            CONSOLE,
            &mut logs,
            [float_pane.width() as u32, float_pane.height() as u32],
            Duration::ZERO,
        )?;
        assert_eq!(editor.app.console.rows.offset, 1_250.0);
        assert!(
            keyed_click(&mut editor, CONSOLE, &mut logs, "console_window")?
                .iter()
                .any(|command| matches!(command, HostCommand::DockPane(CONSOLE)))
        );

        let scene_node = dock.item_location(scene).ok_or("Scene missing")?.node;
        dock.remove_item(console)?;
        let _ = dock.drain_events();
        dock.add_item(console, scene_node, DropZone::Center, None)?;
        dock.activate_item(console)?;
        let returned = dock_frame(&dock, &mut chrome, bounds)?;
        editor.app.dock_presented(PRIMARY, &returned);
        assert!(returned.layout().contained.is_empty());
        assert_eq!(docking::presented_floating(&returned, console), Some(false));
        assert!(docking::shares_tab_group(&returned, scene, console));
        editor.frame(CONSOLE, &mut logs, SIZE, Duration::ZERO)?;
        assert_eq!(editor.app.console.rows.offset, 1_250.0);

        let smoke = SmokeRun::new(SmokeMode::Drag, logs.root, None);
        smoke.step.set(Smoke::Docked);
        editor.app.smoke = Some(smoke.clone());
        editor.frame(CONSOLE, &mut logs, SIZE, Duration::ZERO)?;
        editor.app.dock_presented(PRIMARY, &returned);
        let Smoke::Floating { offset } = smoke.step.get() else {
            return Err(
                "Drag smoke did not see rendered Console glyphs in the docked frame".into(),
            );
        };

        let console_tab = tab_center(&returned, console)?;
        let float_point = LogicalPoint::new(300.0, 225.0)?;
        let suppress = DragModifiers {
            suppress_docking: true,
            preserve_group_as_layout_tab: false,
        };
        input.pointer_down(
            &mut dock,
            &mut chrome,
            &returned,
            console_tab,
            PointerButton::Primary,
            PointerClearance::Unobstructed,
            &metrics,
        )?;
        input.pointer_move(
            &mut dock,
            &mut chrome,
            &returned,
            float_point,
            suppress,
            Duration::from_millis(64),
            &metrics,
        )?;
        let float_preview = dock_frame(&dock, &mut chrome, bounds)?;
        editor.app.dock_presented(PRIMARY, &float_preview);
        assert_eq!(smoke.step.get(), Smoke::Floating { offset });
        input.pointer_up(
            &mut dock,
            &mut chrome,
            &float_preview,
            float_point,
            PointerButton::Primary,
            &metrics,
        )?;
        let floated = dock_frame(&dock, &mut chrome, bounds)?;
        assert_eq!(docking::presented_floating(&floated, console), Some(true));
        let float =
            docking::contained_frame(&floated, console).ok_or("Floating Console missing")?;
        editor.frame(
            CONSOLE,
            &mut logs,
            [
                float.content_bounds.width() as u32,
                float.content_bounds.height() as u32,
            ],
            Duration::ZERO,
        )?;
        editor.app.dock_presented(PRIMARY, &floated);
        assert_eq!(smoke.step.get(), Smoke::Returning { offset });
        let floating_tab =
            tab_center(&floated, console).or_else(|_| dock_center(float.title_bounds))?;
        input.pointer_down(
            &mut dock,
            &mut chrome,
            &floated,
            floating_tab,
            PointerButton::Primary,
            PointerClearance::Unobstructed,
            &metrics,
        )?;
        input.pointer_move(
            &mut dock,
            &mut chrome,
            &floated,
            scene_center,
            DragModifiers::default(),
            Duration::from_millis(80),
            &metrics,
        )?;
        let dragging = dock_frame(&dock, &mut chrome, bounds)?;
        let center_guide = dock_center(
            dragging
                .layout()
                .overlay
                .as_ref()
                .ok_or("Returning overlay missing")?
                .guide_clusters
                .iter()
                .flat_map(|cluster| &cluster.buttons)
                .find(|button| button.zone == DropZone::Center)
                .ok_or("Center docking guide missing")?
                .bounds,
        )?;
        input.pointer_move(
            &mut dock,
            &mut chrome,
            &dragging,
            center_guide,
            DragModifiers::default(),
            Duration::from_millis(96),
            &metrics,
        )?;
        let merge_preview = dock_frame(&dock, &mut chrome, bounds)?;
        editor.app.dock_presented(PRIMARY, &merge_preview);
        assert_eq!(smoke.step.get(), Smoke::Returning { offset });
        input.pointer_up(
            &mut dock,
            &mut chrome,
            &merge_preview,
            center_guide,
            PointerButton::Primary,
            &metrics,
        )?;
        let redocked = dock_frame(&dock, &mut chrome, bounds)?;
        assert!(redocked.layout().contained.is_empty());
        assert_eq!(docking::presented_floating(&redocked, console), Some(false));
        assert!(
            docking::shares_tab_group(&redocked, scene, console),
            "The center-guide drop must put Console directly beside Scene in the tab strip"
        );
        editor.frame(CONSOLE, &mut logs, SIZE, Duration::ZERO)?;
        editor.app.dock_presented(PRIMARY, &redocked);
        assert_eq!(smoke.step.get(), Smoke::Complete);

        assert!(editor.app.workspace.document.toggle_visibility(0)?);
        for decision in [CloseDecision::Cancel, CloseDecision::Allow] {
            let CloseOutcome::Pending(plan) = dock.request_close(CloseScope::Item(preview))? else {
                return Err("Preview close plan missing".into());
            };
            let [item] = plan.pending_items.as_slice() else {
                return Err("Expected one Preview close decision".into());
            };
            assert_eq!(item.item, preview);
            let view = workspace.plan_close(fret_host::HostWindowId(2), vec![PREVIEW]);
            assert_eq!(
                editor.app.on_close(&view, CloseReason::Window),
                CloseDecision::Allow
            );
            assert!(editor.app.pending_close.is_none());
            let host_plan = workspace.plan_close(PRIMARY, vec![SCENE]);
            assert_eq!(
                editor.app.on_close(&host_plan, CloseReason::SessionExit),
                CloseDecision::Defer
            );
            let secondary = workspace.plan_close(fret_host::HostWindowId(2), vec![PREVIEW]);
            assert_eq!(
                editor.app.on_close(&secondary, CloseReason::SessionExit),
                CloseDecision::Allow
            );
            editor.frame(SCENE, &mut scene_ui, SIZE, Duration::ZERO)?;
            let button = labelled(
                &scene_ui,
                if decision == CloseDecision::Cancel {
                    "Cancel"
                } else {
                    "Discard"
                },
            )?;
            click(&mut editor, SCENE, &mut scene_ui, button)?;
            let events = std::mem::take(&mut editor.app.close_events);
            let [
                fret_host::session::HostEvent::ResolveClose {
                    plan: resolved,
                    decision: actual,
                },
            ] = events.as_slice()
            else {
                return Err(format!("Expected one ResolveClose event, got {events:?}").into());
            };
            assert_eq!(resolved, &host_plan);
            assert_eq!(*actual, decision);
            assert!(editor.app.workspace.document.history.is_dirty());
            assert!(editor.app.pending_close.is_none());
            let close = if *actual == CloseDecision::Allow {
                DockCloseDecision::Approve
            } else {
                DockCloseDecision::Veto
            };
            let _ = dock.resolve_close(item.token, close);
            let settled = dock_frame(&dock, &mut chrome, bounds)?;
            assert_eq!(
                settled.tabs().iter().any(|tab| tab.item() == Some(preview)),
                decision == CloseDecision::Cancel
            );
        }
        Ok(())
    }

    fn dock_frame(
        dock: &Dockspace,
        chrome: &mut DockChromeState,
        bounds: LogicalRect,
    ) -> Result<SolvedSurface> {
        let mut text = TextLayoutCache::new();
        let mut titles = TabTextNodes::new();
        let text_style = fret_core::text::TextStyle::default();
        let style = text_style.resolve(Direction::Ltr, None, 16.0);
        let mut measurer = TabLabelMeasurer::new(&mut text, &mut titles, style, 1.0);
        Ok(chrome.solve(
            dock,
            docking::SURFACE,
            bounds,
            LayoutDirection::Ltr,
            &StaticMetrics::default(),
            &mut measurer,
        )?)
    }

    fn tab_center(surface: &SolvedSurface, item: dockspace::ItemId) -> Result<LogicalPoint> {
        let tab = surface
            .tabs()
            .iter()
            .find(|tab| tab.item() == Some(item))
            .ok_or("Dock tab missing")?;
        Ok(LogicalPoint::new(
            f64::from(tab.bounds().x + tab.bounds().width * 0.5),
            f64::from(tab.bounds().y + tab.bounds().height * 0.5),
        )?)
    }

    fn dock_center(rect: LogicalRect) -> Result<LogicalPoint> {
        Ok(LogicalPoint::new(
            rect.x() + rect.width() / 2.0,
            rect.y() + rect.height() / 2.0,
        )?)
    }

    #[test]
    fn workbench_pseudo_localization() -> Result<()> {
        check_localized_workbench()
    }

    #[test]
    fn workbench_outliner_accessibility() -> Result<()> {
        check_outliner_accessibility()
    }

    #[test]
    fn select_presence_replays_removal_into_live_accesskit_tree() -> Result<()> {
        use accesskit::TreeId;
        use accesskit_consumer::{NodeRef, Tree, TreeChangeHandler};
        use fret_a11y::{Accessibility, GraftTarget};
        use fret_base::BaseRuntime;
        use fret_core::{
            SeatId, UiTree,
            layout::{LayoutPass, ViewportMetrics},
        };
        use fret_data::{DataStore, parse_blueprint};

        struct IgnoreChanges;
        impl TreeChangeHandler for IgnoreChanges {
            fn node_added(&mut self, _: &NodeRef<'_>) {}
            fn node_updated(&mut self, _: &NodeRef<'_>, _: &NodeRef<'_>) {}
            fn focus_moved(&mut self, _: Option<&NodeRef<'_>>, _: Option<&NodeRef<'_>>) {}
            fn node_removed(&mut self, _: &NodeRef<'_>) {}
        }

        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mut controls = BaseRuntime::default();
        let mut text = TextLayoutCache::new();
        let mount = controls.mount(
            &mut tree,
            &mut store,
            parse_blueprint(
                r#"
                @fret(1)

                export component Picker() {
                    col(w: 320dp, h: 240dp) {
                        select(key: "picker", w: 180dp) {
                            row(key: "opener", w: 100dp, h: 30dp, a11y_label: "Pick") @wire(headless::Select::Trigger) as part trigger
                            col(key: "popup", w: 100dp) @wire(headless::Select::Content) as part content {
                                text("One", key: "one", item_key: "one", h: 24dp, selectable: false)
                                    @wire(headless::Select::Option) as part option
                                text("Two", key: "two", item_key: "two", h: 24dp, selectable: false)
                                    @wire(headless::Select::Option) as part option
                            }
                        }
                    }
                }
            "#,
            )?,
            "Picker",
            Default::default(),
        )?;
        let root = mount.root();
        let [picker, opener, popup, one, two] =
            ["picker", "opener", "popup", "one", "two"].map(|key| {
                mount
                    .live_nodes()
                    .find(|&node| tree.key(node) == Some(key))
                    .unwrap()
            });
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let mut publish = |bridge: &mut Accessibility, tree: &mut UiTree| {
            tree.layout(
                LayoutPass::new(ViewportMetrics::new([320.0, 240.0])).with_text(&mut text, 1.0),
            );
            bridge.update(tree, root, &mut text, GraftTarget::new(TreeId::ROOT, 1.0))
        };
        let mut consumer = Tree::new(publish(&mut bridge, &mut tree).pop().unwrap(), true);
        assert!(tree.set_focus_in(root, opener));
        let id = controls.control(picker).unwrap();
        assert!(controls.open_collection(&mut tree, root, id, SeatId::PRIMARY));
        tree.set_exit_transition(popup, true);
        for update in publish(&mut bridge, &mut tree) {
            consumer.update_and_process_changes(update, &mut IgnoreChanges);
        }
        let [opener_id, popup_id, first_id, second_id] =
            [opener, popup, one, two].map(|node| bridge.published_id(node).unwrap());
        let node = |consumer: &Tree, id| {
            consumer
                .state()
                .node_by_tree_local_id(id, TreeId::ROOT)
                .is_some()
        };
        let active = |consumer: &Tree| {
            consumer
                .state()
                .node_by_tree_local_id(opener_id, TreeId::ROOT)
                .unwrap()
                .data()
                .active_descendant()
        };
        assert_eq!(active(&consumer), Some(first_id));
        assert!(
            [popup_id, first_id, second_id]
                .into_iter()
                .all(|id| node(&consumer, id))
        );

        let _ = controls.dispatch(
            &mut tree,
            &mut store,
            root,
            InputEvent::KeyDown {
                stroke: KeyStroke::logical(KeyCode::Escape, Modifiers::default()),
                repeat: false,
            },
            Default::default(),
        );
        let attempt = tree.drain_dismiss_attempts().next().unwrap();
        assert!(controls.resolve_collection_dismissal(&mut tree, &store, attempt, true));
        for exit_complete in [false, true] {
            if exit_complete {
                tree.finish_exit_transition(popup);
                let _ = tree.tick_animations(0.0);
            }
            for update in publish(&mut bridge, &mut tree) {
                consumer.update_and_process_changes(update, &mut IgnoreChanges);
            }
            assert_eq!(tree.layer_surface(popup).is_none(), exit_complete);
            assert!([popup_id, first_id, second_id].into_iter().all(
                |id| !node(&consumer, id) && bridge.published_node(TreeId::ROOT, id).is_none()
            ));
            assert_eq!(active(&consumer), None);
        }
        Ok(())
    }

    fn check_outliner_accessibility() -> Result<()> {
        use fret_a11y::{Accessibility, GraftTarget};

        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let mut bridge = Accessibility::default();
        bridge.set_active(true);
        let update = bridge
            .update(
                &scene.tree,
                scene.root,
                &mut editor.text,
                GraftTarget::new(accesskit::TreeId::ROOT, 1.0),
            )
            .pop()
            .ok_or("Missing AccessKit tree")?;
        let consumer = accesskit_consumer::Tree::new(update, true);
        let outline = editor.app.workspace.hierarchy.outline;
        let id = bridge
            .published_id(outline)
            .ok_or("Outliner absent in AccessKit")?;
        let node = consumer
            .state()
            .node_by_tree_local_id(id, accesskit::TreeId::ROOT)
            .ok_or("Outliner absent in AccessKit")?;
        assert_eq!(node.role(), accesskit::Role::Tree);
        let row = editor
            .app
            .workspace
            .hierarchy
            .row(0)
            .ok_or("Outliner row is missing")?;
        assert!(
            scene.accessibility_action(
                SCENE,
                editor.app.as_mut(),
                &bridge,
                accesskit::ActionRequest {
                    action: accesskit::Action::Click,
                    target_tree: accesskit::TreeId::ROOT,
                    target_node: bridge
                        .published_id(row)
                        .ok_or("Outliner row absent in AccessKit")?,
                    data: None,
                }
            )
        );
        Ok(())
    }

    fn check_localized_workbench() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let outline = editor.app.workspace.hierarchy.outline;
        let row = editor
            .app
            .workspace
            .hierarchy
            .row(0)
            .ok_or("Outliner row is missing")?;
        click(&mut editor, SCENE, &mut scene, row)?;
        scene
            .store
            .set_localizer(Some(Box::new(PseudoLocalizer::new(
                EnglishWorkbench,
                Direction::Rtl,
            ))));
        let status = PseudoLocalizer::transform("Scene is ready", Direction::Rtl);
        super::super::set_label(&mut scene.store, "editor.status", &status);
        let rename = PseudoLocalizer::transform("Sector component", Direction::Rtl);
        assert!(editor.app.workspace.document.rename(0, &rename)?);
        editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
        assert_eq!(scene.tree.root_direction(), Direction::Rtl);
        assert!(scene.tree.node_ids().any(|node| {
            scene.tree.eligibility(node).is_painted()
                && scene
                    .tree
                    .text_content(node)
                    .is_some_and(|text| text.as_str() == status)
        }));
        assert!(scene.tree.node_ids().any(|node| {
            scene
                .tree
                .text_content(node)
                .is_some_and(|text| text.as_str() == rename)
                && std::iter::successors(Some(node), |&node| scene.tree.parent(node))
                    .any(|node| node == row)
        }));
        let label = labelled(&scene, "Command palette")?;
        let root = scene.tree.bounds(scene.root).unwrap();
        for node in [label, outline, row] {
            let rect = scene.tree.visual_bounds(node).unwrap();
            assert!(rect.width > 0.0 && rect.height > 0.0);
            assert!(root.contains(rect.x, rect.y));
            assert!(root.contains(rect.x + rect.width, rect.y + rect.height));
        }
        check_layout_anomalies(&scene, &editor.app.workspace.mount, &mut editor.text);
        Ok(())
    }

    fn check_layout_anomalies(
        scene: &HostedSurface,
        mount: &fret_data::runtime::MountedBundle,
        text: &mut TextLayoutCache,
    ) {
        use fret_tooling::oracle::{
            LayoutInput, LayoutIssueKind, LayoutPolicy, LayoutSource, OracleVerdict, inspect_layout,
        };

        let anomalies: Vec<_> = inspect_layout(
            LayoutInput::new(&scene.tree, scene.root, text, LayoutPolicy::AllBoxes).with_source(
                Some(LayoutSource::new(&scene.store, mount, None, "editor.fret")),
            ),
        )
        .into_issues()
        .into_iter()
        .filter(|issue| {
            issue.finding().verdict() == OracleVerdict::Fail
                && matches!(
                    issue.kind(),
                    LayoutIssueKind::ZeroWidth
                        | LayoutIssueKind::ZeroHeight
                        | LayoutIssueKind::ChildOverflow { .. }
                        | LayoutIssueKind::TextTruncation
                )
        })
        .collect();
        assert!(
            anomalies.is_empty(),
            "{:#?}",
            anomalies
                .iter()
                .map(|issue| {
                    let ancestry: Vec<_> =
                        std::iter::successors(Some(issue.node()), |&node| scene.tree.parent(node))
                            .filter_map(|node| scene.tree.key(node))
                            .take(4)
                            .collect();
                    (
                        issue.node(),
                        mount.source_span(issue.node()),
                        ancestry,
                        issue.kind(),
                        issue.finding().measurements(),
                    )
                })
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn inspector_groups_actions_and_centers_scrub_captions_at_both_widths() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        for size in [SIZE, NARROW_SIZE] {
            editor.frame(SCENE, &mut scene, size, Duration::ZERO)?;
            let tree = &scene.tree;
            let rect = |node| tree.visual_bounds(node).expect("Visible inspector part");
            let center = |node| rect(node).y + rect(node).height * 0.5;
            for (name, accessory) in [
                ("Rotation", labelled(&scene, "Rotation: Keyed")?),
                ("Size", field(&scene, "Size", "reset")?),
            ] {
                let title = field(&scene, name, "field-name")?;
                let keyframe = field(&scene, name, "keyframe")?;
                assert!(rect(title).x < rect(accessory).x && rect(accessory).x < rect(keyframe).x);
                for action in [accessory, keyframe] {
                    assert!(
                        (center(title) - center(action)).abs() < 1.1,
                        "{name} {size:?}"
                    );
                }
                assert!(
                    rect(field(&scene, name, "input")?).y
                        >= rect(keyframe).y + rect(keyframe).height
                );
            }
            for label in [
                "Rotation X",
                "Rotation Y",
                "Rotation Z",
                "Rotation W",
                "Size",
            ] {
                let input = if label == "Size" {
                    field(&scene, "Size", "input")?
                } else {
                    labelled(&scene, label)?
                };
                let owner = scene
                    .controls
                    .part_owner(input)
                    .ok_or_else(|| format!("Missing owner {label} {:?}", tree.key(input)))?;
                let handle = scene
                    .controls
                    .state(owner.control())
                    .unwrap()
                    .part(fret_base::PartId("handle"))
                    .ok_or("Missing scrub handle")?;
                let text = tree.children(handle)[0];
                assert_eq!(rect(handle).width, 18.0);
                assert!(rect(text).height < rect(handle).height);
                assert!(
                    (center(text) - center(input)).abs() < 1.1,
                    "{label} {size:?}"
                );
            }
        }
        Ok(())
    }

    #[test]
    fn scaled_numeric_handles_and_commands_fit_their_captions() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        editor.scaled_frame(SCENE, &mut scene, [1920, 1200], 2., 1.)?;
        let rect = |node| scene.tree.bounds(node).unwrap();
        for label in ["Position X", "Position Y", "Position Z", "Rotation W"] {
            let input = labelled(&scene, label)?;
            let owner = scene.controls.part_owner(input).unwrap();
            let handle = scene
                .controls
                .state(owner.control())
                .unwrap()
                .part(fret_base::PartId("handle"))
                .unwrap();
            let caption = rect(scene.tree.children(handle)[0]);
            let hit = rect(handle);
            let value = rect(input);
            assert!(
                caption.width <= hit.width && caption.height <= hit.height,
                "{label} {caption:?} {hit:?}"
            );
            assert!(
                value.height >= 36. && (value.height - hit.height).abs() < 1.,
                "{label} {hit:?} {value:?}"
            );
        }
        let command = labelled(&scene, "Add optional value")?;
        let glyph = rect(scene.tree.children(command)[0]);
        assert!(glyph.width + 4. <= rect(command).width && glyph.height <= rect(command).height);
        Ok(())
    }

    #[test]
    fn marked_outliner_buttons_contrast_with_selected_and_resting_rows() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        for (id, key) in [
            (0, "outline-layer"),
            (1, "outline-eye"),
            (2, "outline-lock"),
        ] {
            let row = editor.app.workspace.hierarchy.row(id).unwrap();
            let button = scene.tree.find_by_key(row, key).unwrap();
            click(&mut editor, SCENE, &mut scene, button)?;
        }
        let luminance = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        for theme in ["dark", "light", "high_contrast"] {
            editor.app.theme = theme;
            editor.frame(SCENE, &mut scene, SIZE, Duration::from_millis(200))?;
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            let hierarchy = &editor.app.workspace.hierarchy;
            let selected = scene.tree.style(hierarchy.row(0).unwrap()).unwrap();
            let resting = scene.tree.style(hierarchy.outline).unwrap().background;
            assert!(
                selected
                    .decoration
                    .as_ref()
                    .is_some_and(|d| d.ring_width >= 2.)
            );
            for (id, key) in [
                (0, "outline-layer"),
                (1, "outline-eye"),
                (2, "outline-lock"),
            ] {
                let row = hierarchy.row(id).unwrap();
                let button = scene.tree.find_by_key(row, key).unwrap();
                let fill = scene.tree.style(button).unwrap().background;
                assert_eq!(fill.a, 1., "{theme} {key}");
                for adjacent in [
                    selected.background,
                    resting,
                    scene.tree.node_foreground(scene.tree.children(button)[0]),
                ] {
                    let (a, b) = (luminance(fill), luminance(adjacent));
                    assert!(
                        (a.max(b) + 0.05) / (a.min(b) + 0.05) >= 3.,
                        "{theme} {key}: {fill:?} vs {adjacent:?}"
                    );
                }
            }
        }
        Ok(())
    }

    #[test]
    fn toggle_field_projects_feedback_and_preserves_read_only_semantics() -> Result<()> {
        use super::super::{compile_module, inspector};
        let source = concat!(
            include_str!("workbench_inspector.fret"),
            r#"
export component ToggleProbe() {
    state checked: Bool? = false
    state mixed: Bool = false
    state locked: Bool = false
    state disabled: Bool = false
    col {
        ToggleField(value <=> checked, row_id: "visible", label: "Visible", read_only: locked, mixed: mixed, disabled: disabled)
    }
}
"#
        );
        let module = inspector::compile_skin(compile_module(
            "workbench_inspector.fret",
            &[
                ("workbench_inspector.fret", source),
                ("inspector_color.fret", include_str!("inspector_color.fret")),
            ],
            &inspector::skin_tags(),
        )?)?;
        let mut tree = fret_core::UiTree::new();
        let mut store = fret_data::DataStore::new();
        let mut mount = module.mount(&mut tree, &mut store, "ToggleProbe", Default::default())?;
        let root = mount.root();
        let checkbox = tree.find_by_key(root, "boolean-field").unwrap();
        let trigger = tree.children(checkbox)[0];
        let instance = mount.root_instance();
        let mut sample = |checked, mixed, locked, disabled, flags| -> Result<_> {
            for (name, value) in [
                ("checked", checked),
                ("mixed", mixed),
                ("locked", locked),
                ("disabled", disabled),
            ] {
                let _ =
                    mount.set_local(&mut store, instance, name, fret_core::UiValue::Bool(value));
            }
            tree.set_pseudo_state(
                trigger,
                PseudoState::HOVERED | PseudoState::ACTIVE | PseudoState::FOCUS_VISIBLE,
                false,
            );
            tree.set_pseudo_state(trigger, flags, true);
            mount.flush(&mut tree, &mut store)?;
            Ok((
                tree.style(trigger).unwrap(),
                tree.children(trigger).len(),
                tree.pseudo_state(checkbox),
            ))
        };
        let idle = PseudoState::empty();
        let (off, empty, _) = sample(false, false, false, false, idle)?;
        assert_eq!(empty, 0);
        let hover = sample(false, false, false, false, PseudoState::HOVERED)?.0;
        let press = sample(false, false, false, false, PseudoState::ACTIVE)?.0;
        assert_ne!(off.background, hover.background);
        assert_ne!(press.background, hover.background);
        assert_ne!(press.background, off.background);
        let (on, glyph, _) = sample(true, false, false, false, idle)?;
        assert_eq!(glyph, 1);
        assert_ne!(on.background, off.background);
        assert_ne!(
            on.background,
            sample(true, false, false, false, PseudoState::ACTIVE)?
                .0
                .background
        );
        let (mixed, glyph, _) = sample(false, true, false, false, idle)?;
        assert_eq!(glyph, 1);
        assert_eq!(mixed.background, on.background);
        let focus = sample(true, false, false, false, PseudoState::FOCUS_VISIBLE)?.0;
        assert_eq!(focus.decoration.unwrap().ring_width, 2.0);
        let (locked, _, state) = sample(true, false, true, false, PseudoState::ACTIVE)?;
        assert!(state.contains(PseudoState::READ_ONLY) && !state.contains(PseudoState::DISABLED));
        assert_eq!(locked.background, on.background);
        let (disabled, _, state) = sample(true, false, false, true, PseudoState::ACTIVE)?;
        assert!(state.contains(PseudoState::DISABLED));
        assert_ne!(disabled.background, locked.background);
        let mut input = frame_input(root, SIZE);
        let env = fret_data::SurfaceEnvironment::new(input.viewport, 1., 1.)
            .with(|env| env.pointer_coarse = true);
        store.set_surface_environment(&tree, root, env);
        mount.flush(&mut tree, &mut store)?;
        input.viewport = env.viewport;
        input.layout(&mut tree, &mut super::super::editor_fonts(false));
        let hit = tree.bounds(trigger).unwrap();
        assert!(hit.width >= 44. && hit.height >= 44., "{hit:?}");
        Ok(())
    }

    #[test]
    fn visible_checkmark_meets_contrast_thresholds_in_all_studio_themes() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let luminance = |c: fret_render::Color| 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
        let mut fills = Vec::new();
        for (theme, minimum) in [("dark", 4.5), ("light", 4.5), ("high_contrast", 7.0)] {
            let mut env = fret_data::SurfaceEnvironment::new(
                frame_input(scene.root, SIZE).viewport,
                1.0,
                1.0,
            );
            env.high_contrast = theme == "high_contrast";
            scene
                .store
                .set_surface_environment(&scene.tree, scene.root, env);
            if !env.high_contrast {
                editor.app.theme = theme;
            }
            editor.frame(SCENE, &mut scene, SIZE, Duration::ZERO)?;
            let checkbox = field(&scene, "Visible", "boolean-field")?;
            let trigger = scene.tree.children(checkbox)[0];
            let glyph = scene.tree.children(trigger)[0];
            let ink = scene.tree.node_foreground(glyph);
            let fill = scene.tree.style(trigger).unwrap().background;
            assert!(
                !fills.contains(&fill),
                "Theme did not change the accent for {theme}"
            );
            fills.push(fill);
            assert_eq!((ink.a, fill.a), (1.0, 1.0));
            let (a, b) = (luminance(ink), luminance(fill));
            let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
            assert!(ratio >= minimum, "{theme} {ratio}: {ink:?} on {fill:?}");
        }
        Ok(())
    }

    #[test]
    fn workbench_reflows_vec4_in_a_280_pixel_inspector() -> Result<()> {
        let (mut editor, mut scene, _, _) = HeadlessEditor::new()?;
        let mut narrow = false;
        editor.interactive_snapshots(&mut scene, |_, scene, size, name| {
            if name == "editor-inspector-narrow-280" {
                assert_eq!(size, NARROW_SIZE);
                check_narrow_inspector(scene)?;
                check_workbench_chrome(scene)?;
                narrow = true;
            }
            Ok(())
        })?;
        assert!(narrow);
        Ok(())
    }

    fn check_workbench_chrome(scene: &HostedSurface) -> Result<()> {
        let tree = &scene.tree;
        let caption = |label: &str| {
            let mut nodes = vec![scene.root];
            while let Some(node) = nodes.pop() {
                if tree.eligibility(node).is_painted()
                    && tree
                        .text_content(node)
                        .is_some_and(|text| text.as_str() == label)
                {
                    return Ok(node);
                }
                nodes.extend(tree.children(node));
            }
            Err(format!("Missing workbench caption {label}"))
        };
        let mut previous_right = 0.0;
        for label in [
            "File",
            "Edit",
            "View",
            "Help",
            "Undo",
            "Inspect UI",
            "Assets",
            "Stage",
        ] {
            let node = caption(label)?;
            let color = tree.node_foreground(node);
            assert!(
                color.r > 0.1 && color.g > 0.1 && color.b > 0.1,
                "{label}: {color:?}"
            );
            if matches!(label, "File" | "Edit" | "View" | "Help") {
                let bounds = tree.bounds(node).ok_or("Missing menu caption bounds")?;
                assert!(
                    bounds.x >= previous_right + 2.0,
                    "Menu spacing before {label}"
                );
                previous_right = bounds.x + bounds.width;
            }
        }
        Ok(())
    }

    fn check_narrow_inspector(scene: &HostedSurface) -> Result<()> {
        let inspector = find(scene, "inspector_fields")?;
        assert_eq!(
            scene
                .tree
                .bounds(inspector)
                .ok_or("Inspector bounds")?
                .width,
            280.0
        );
        let axes = field(scene, "Rotation", "axes")?;
        let mut geometry = Vec::new();
        for axis in ["X", "Y", "Z", "W"] {
            let node = labelled(scene, &format!("Rotation {axis}"))?;
            assert!(
                std::iter::successors(scene.tree.parent(node), |&parent| scene.tree.parent(parent))
                    .any(|ancestor| ancestor == axes)
            );
            geometry.push(scene.tree.bounds(node).ok_or("Vector input bounds")?);
        }
        let [x, y, z, w]: [_; 4] = geometry.try_into().expect("four vector channels");
        assert!([x, y, z, w].iter().all(|rect| rect.width >= 40.0));
        assert_eq!((x.x, y.x), (z.x, w.x));
        assert_eq!(x.y, y.y);
        assert_eq!(z.y, w.y);
        assert!(y.x > x.x && z.y > x.y);
        Ok(())
    }

    struct EnglishWorkbench;

    impl Localizer for EnglishWorkbench {
        fn revision(&self) -> u64 {
            1
        }

        fn locale(&self) -> &str {
            "en"
        }

        fn direction(&self) -> Direction {
            Direction::Ltr
        }

        fn format(&self, request: &L10nRequest<'_>, output: &mut String) -> bool {
            let source = match request.key {
                "editor-commands" => "Commands",
                "editor-command-palette" => "Command palette",
                "editor-scene-viewport" => "Scene viewport",
                "editor-assets" => "Assets",
                "editor-asset-zoom-out" => "Smaller asset tiles",
                "editor-asset-zoom-in" => "Larger asset tiles",
                _ => return false,
            };
            output.push_str(source);
            true
        }
    }
}
