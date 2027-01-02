mod capture;
#[cfg(feature = "backend-wgpu")]
mod gpu;
mod package;
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
mod stream;

#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use std::sync::Arc;
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use std::time::Duration;

use fret_base::{BaseRuntime, CONTROL_TAGS};
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_compiler::CompileOutput;
use fret_compiler::{StreamingCompileContext, StreamingCompiler};
use fret_core::{
    InputEvent, InputResponse, NodeId, PathId, UiAction, UiTree, UiValue, text::TextLayoutCache,
};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_data::frame::SurfaceFrameInput;
#[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_data::runtime::FretBundle;
use fret_data::{
    DataStore,
    runtime::{BundleMountOptions, MountedBundle},
};
#[cfg(feature = "backend-cpu")]
use fret_host::SharedCpuContext;
#[cfg(feature = "backend-wgpu")]
use fret_host::SharedGpuContext;
use fret_host::{
    AppHost, ClipboardService, HostApp, HostBackend, HostCommand, HostConfig, SurfaceId,
    session::HostedSurface,
};
#[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
use fret_host::{FrameRequests, session::RedrawPolicy};
use fret_syntax::{ParseLimits, SyntaxKind, lexer};

pub use capture::capture;
pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

const SIZE: [u32; 2] = [820, 1220];
const SOURCE: &str = include_str!("relocation.fret");
const ACTIONS: &[&str] = &["replay.toggle", "replay.restart", "replay.rate"];
const SLIDERS: [&str; 3] = ["budget_slider", "rate_slider", "down_slider"];
const HOME_PRICES: [f64; 3] = [425_000.0, 650_000.0, 325_000.0];

struct Planner {
    chrome: MountedBundle,
    content: Option<MountedBundle>,
    compiler: StreamingCompiler<'static>,
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    native: Option<stream::NativeStream>,
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    last_output: Option<Arc<CompileOutput>>,
    boundaries: Vec<usize>,
    status_paths: [PathId; 4],
    content_paths: [PathId; 6],
    cursor: usize,
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    publications: usize,
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    credit: f64,
    playing: bool,
    complete: bool,
    fast: bool,
    error: Option<String>,
}

fn options(parent: Option<NodeId>) -> BundleMountOptions<'static> {
    BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with(|options| {
            options.parent = parent;
            options.capture_properties = true;
        })
}

fn mortgage(price: f64, rate: f64, down: f64) -> f64 {
    let principal = price * (1.0 - down / 100.0);
    let monthly_rate = rate / 1200.0;
    if monthly_rate == 0.0 {
        principal / 360.0
    } else {
        principal * monthly_rate / (1.0 - (1.0 + monthly_rate).powi(-360))
    }
}

fn compiler() -> Result<StreamingCompiler<'static>> {
    Ok(StreamingCompiler::with_context(
        StreamingCompileContext::new(
            package::snapshot()?,
            "planner",
            "planner/src/relocation.fret",
        ),
    ))
}

fn token_boundaries(source: &str) -> Vec<usize> {
    let lexed = lexer::lex(source, ParseLimits::default());
    assert!(lexed.diagnostics.is_empty(), "{:?}", lexed.diagnostics);
    let mut boundaries = Vec::new();
    for token in lexed.tokens {
        if token.kind().is_trivia() {
            continue;
        }
        if matches!(token.kind(), SyntaxKind::String | SyntaxKind::FmtText) {
            let start = token.range().start as usize;
            for (offset, character) in source[start..token.range().end as usize].char_indices() {
                if character == ' ' {
                    boundaries.push(start + offset + 1);
                }
            }
        }
        boundaries.push(token.range().end as usize);
    }
    boundaries.push(source.len());
    boundaries.sort_unstable();
    boundaries.dedup();
    boundaries.retain(|end| *end > 0);
    boundaries
}

impl Planner {
    fn new() -> Result<(Self, HostedSurface, TextLayoutCache)> {
        let (mut tree, mut store, mut controls) =
            (UiTree::new(), DataStore::new(), BaseRuntime::default());
        let paths = [
            "replay.status",
            "replay.playing",
            "replay.complete",
            "replay.fast",
        ]
        .map(|key| store.path(key));
        let content_paths = [
            "planner.budget_preview",
            "planner.rate_preview",
            "planner.down_preview",
            "planner.austin_payment",
            "planner.seattle_payment",
            "planner.lisbon_payment",
        ]
        .map(|key| store.path(key));
        for &path in &content_paths[..3] {
            let _ = store.set(path, UiValue::Null);
        }
        for (&path, price) in content_paths[3..].iter().zip(HOME_PRICES) {
            let _ = store.set(path, mortgage(price, 6.0, 20.0).into());
        }
        let chrome = package::chrome()?.mount(
            "Chrome",
            &mut tree,
            &mut store,
            options(None)
                .with_extern_paths(&paths)
                .with_actions(ACTIONS),
        )?;
        controls.attach_bundle(&mut tree, &mut store, &chrome)?;
        let mut ui = HostedSurface::new(tree, store, controls, chrome.root());
        let mut text = TextLayoutCache::new();
        text.register_font_bytes(include_bytes!(
            "../../../../registries/fret-ui-app/fonts/InterVariable.ttf"
        ));
        let mut planner = Self {
            chrome,
            content: None,
            compiler: compiler()?,
            #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
            native: None,
            #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
            last_output: None,
            boundaries: token_boundaries(SOURCE),
            status_paths: paths,
            content_paths,
            cursor: 0,
            #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
            publications: 0,
            #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
            credit: 0.0,
            playing: true,
            complete: false,
            fast: false,
            error: None,
        };
        planner.status(&mut ui)?;
        Ok((planner, ui, text))
    }

    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn rate(&self) -> u32 {
        if self.fast { 60 } else { 30 }
    }

    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn publish(&mut self, ui: &mut HostedSurface, output: &CompileOutput) -> Result<()> {
        if !output
            .public_interface
            .as_ref()
            .is_some_and(|interface| interface.mounts().any(|(name, _)| name == "Relocation"))
        {
            return Ok(());
        }
        let bundle = FretBundle::from_fretb(
            output
                .fretb
                .as_ref()
                .ok_or("stream has no verified bundle")?,
            &Default::default(),
        )?;
        let parent = self
            .chrome
            .host_slot("relocation")
            .ok_or("missing content slot")?;
        let mount_options = options(Some(parent)).with_extern_paths(&self.content_paths);
        if let Some(mount) = &mut self.content {
            ui.controls.reload_bundle_streaming(
                &mut ui.tree,
                &mut ui.store,
                mount,
                &bundle,
                "Relocation",
                mount_options,
            )?;
        } else {
            let mut mount =
                bundle.mount("Relocation", &mut ui.tree, &mut ui.store, mount_options)?;
            ui.controls
                .attach_bundle(&mut ui.tree, &mut ui.store, &mount)?;
            ui.controls
                .flush_bundle(&mut ui.tree, &mut ui.store, &mut mount)?;
            self.content = Some(mount);
        }
        self.publications += 1;
        Ok(())
    }

    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn push_next(&mut self, ui: &mut HostedSurface) -> Result<bool> {
        let Some(&end) = self.boundaries.get(self.cursor) else {
            return Ok(false);
        };
        if let Some(native) = &mut self.native {
            native.push(end)?;
        } else {
            let snapshot = stream::snapshot(&mut self.compiler, end)?;
            self.apply_snapshot(ui, snapshot)?;
        }
        self.cursor += 1;
        Ok(true)
    }

    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn apply_snapshot(&mut self, ui: &mut HostedSurface, snapshot: stream::Snapshot) -> Result<()> {
        if let Some(output) = snapshot.output
            && self
                .last_output
                .as_ref()
                .is_none_or(|last| !Arc::ptr_eq(last, &output) && last.fretb != output.fretb)
        {
            self.publish(ui, &output)?;
            self.last_output = Some(output);
        }
        if snapshot.end == SOURCE.len() {
            self.complete = true;
            self.playing = false;
        }
        Ok(())
    }

    fn status(&mut self, ui: &mut HostedSurface) -> Result<()> {
        let status = if let Some(error) = &self.error {
            format!("Stream paused: {error}")
        } else if self.complete {
            "Complete · native UI".to_owned()
        } else {
            let received = self
                .cursor
                .checked_sub(1)
                .map_or(0, |index| self.boundaries[index]);
            let percent = received * 100 / SOURCE.len();
            format!(
                "{} · {percent}%",
                if self.playing { "Writing" } else { "Paused" }
            )
        };
        let values = [
            status.into(),
            self.playing.into(),
            self.complete.into(),
            self.fast.into(),
        ];
        for (path, value) in self.status_paths.into_iter().zip(values) {
            let _ = ui.store.set(path, value);
        }
        ui.controls
            .flush_bundle(&mut ui.tree, &mut ui.store, &mut self.chrome)?;
        Ok(())
    }

    fn update_previews(&self, ui: &mut HostedSurface) -> bool {
        let mut changed = false;
        let mut values = [3200.0, 6.0, 20.0];
        for ((name, &path), value) in SLIDERS
            .into_iter()
            .zip(&self.content_paths)
            .zip(&mut values)
        {
            let state = self.control_state(ui, name);
            if let Some(displayed) = state.and_then(|state| state.displayed_value().as_f64()) {
                *value = displayed;
            }
            let preview = state
                .and_then(|state| state.controlled_value().draft)
                .cloned()
                .unwrap_or(UiValue::Null);
            changed |= ui.store.set(path, preview);
        }
        let annual = self
            .control_state(ui, "annual")
            .and_then(|state| state.displayed_value().as_bool())
            .unwrap_or(false);
        let periods = if annual { 12.0 } else { 1.0 };
        for (&path, price) in self.content_paths[3..].iter().zip(HOME_PRICES) {
            changed |= ui.store.set(
                path,
                (mortgage(price, values[1], values[2]) * periods).into(),
            );
        }
        changed
    }

    fn control_state<'a>(
        &self,
        ui: &'a HostedSurface,
        name: &str,
    ) -> Option<&'a fret_base::ControlState> {
        let node = ui.tree.find_by_key(self.content.as_ref()?.root(), name)?;
        ui.controls.state(ui.controls.control(node)?)
    }

    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    fn advance(&mut self, ui: &mut HostedSurface, dt: Duration) -> Result<bool> {
        let mut changed = false;
        if self.error.is_none()
            && let Some(native) = &mut self.native
            && let Some(snapshot) = native.take_latest()?
        {
            self.apply_snapshot(ui, snapshot)?;
            changed = true;
        }
        if self.playing && !self.complete && self.cursor < self.boundaries.len() {
            self.credit += dt.as_secs_f64() * f64::from(self.rate());
            while self.credit >= 1.0 && !self.complete && self.cursor < self.boundaries.len() {
                self.credit -= 1.0;
                changed |= self.push_next(ui)?;
            }
        }
        if changed {
            self.status(ui)?;
        }
        Ok(changed)
    }

    fn action(&mut self, ui: &mut HostedSurface, action: &str) -> Result<()> {
        match action {
            "replay.toggle" if !self.complete && self.error.is_none() => {
                self.playing = !self.playing;
            }
            "replay.rate" => self.fast = !self.fast,
            "replay.restart" => {
                if let Some(mount) = self.content.take() {
                    ui.controls
                        .unmount_bundle(&mut ui.tree, &mut ui.store, mount)?;
                }
                self.compiler = compiler()?;
                #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
                if self.native.is_some() {
                    self.native = Some(stream::NativeStream::new()?);
                }
                #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
                {
                    self.last_output = None;
                    self.publications = 0;
                    self.credit = 0.0;
                }
                self.cursor = 0;
                self.complete = false;
                self.playing = true;
                self.error = None;
                self.update_previews(ui);
            }
            _ => {}
        }
        self.status(ui)
    }

    fn fail(&mut self, ui: &mut HostedSurface, error: &dyn std::error::Error) {
        eprintln!("streaming_ui: {error}");
        self.error = Some(error.to_string());
        self.playing = false;
        let _ = self.status(ui);
    }

    #[cfg(any(feature = "backend-wgpu", feature = "backend-cpu"))]
    fn prepare_host_frame(
        &mut self,
        ui: &mut HostedSurface,
        input: SurfaceFrameInput,
    ) -> FrameRequests {
        let changed = match self.advance(
            ui,
            Duration::from_secs_f32(input.delta_seconds.clamp(0.0, 0.05)),
        ) {
            Ok(changed) => changed,
            Err(error) => {
                self.fail(ui, error.as_ref());
                true
            }
        };
        FrameRequests::new(
            if self.playing
                || changed
                || self.error.is_none()
                    && self
                        .native
                        .as_ref()
                        .is_some_and(stream::NativeStream::pending)
            {
                RedrawPolicy::Continuous
            } else {
                RedrawPolicy::OnDemand
            },
            Vec::new(),
        )
    }
}

impl HostApp for Planner {
    fn frame_mounts(&mut self, _: SurfaceId) -> impl Iterator<Item = &mut MountedBundle> {
        std::iter::once(&mut self.chrome).chain(self.content.iter_mut())
    }

    #[cfg(feature = "backend-wgpu")]
    fn before_frame(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: &mut SharedGpuContext,
        _: &mut wgpu::CommandEncoder,
        input: SurfaceFrameInput,
        _: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_host_frame(ui, input)
    }

    #[cfg(feature = "backend-cpu")]
    fn before_cpu_frame(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: &mut SharedCpuContext,
        input: SurfaceFrameInput,
        _: &mut TextLayoutCache,
    ) -> FrameRequests {
        self.prepare_host_frame(ui, input)
    }

    fn on_actions(
        &mut self,
        _: SurfaceId,
        ui: &mut HostedSurface,
        _: Option<&InputEvent>,
        _: &mut InputResponse,
        _: &mut ClipboardService,
        _: &mut TextLayoutCache,
    ) -> Vec<HostCommand> {
        let mut redraw = self.update_previews(ui);
        for published in ui.take_published_actions() {
            if let UiAction::Trigger { action, .. } = published.action {
                let name = ui.store.action_interner().resolve(action);
                if let Some(&name) = ACTIONS.iter().find(|&&known| Some(known) == name) {
                    if let Err(error) = self.action(ui, name) {
                        self.fail(ui, error.as_ref());
                    }
                    redraw = true;
                }
            }
        }
        if redraw {
            vec![HostCommand::Redraw(SurfaceId::ROOT)]
        } else {
            Vec::new()
        }
    }
}

pub fn run(backend: HostBackend) -> Result<()> {
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    let (mut planner, ui, text) = Planner::new()?;
    #[cfg(not(any(test, feature = "backend-wgpu", feature = "backend-cpu")))]
    let (planner, ui, text) = Planner::new()?;
    #[cfg(any(test, feature = "backend-wgpu", feature = "backend-cpu"))]
    {
        planner.native = Some(stream::NativeStream::new()?);
    }
    let mut config = HostConfig::new("Move Planner · Native streaming UI", SIZE[0], SIZE[1]);
    config.min_size = Some([640, 640]);
    config.theme = Some(winit::window::Theme::Light);
    config.backend = backend;
    AppHost::new(config, ui)
        .with_text_cache(text)
        .run(planner)?;
    Ok(())
}

#[cfg(test)]
mod tests;
