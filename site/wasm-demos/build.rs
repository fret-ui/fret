//! Compile the native examples' portable modules with browser-owned resource entry points.
//! The browser adapters keep the retained controllers and render passes in one source.

use std::{env, fs, path::Path};

struct Example {
    path: &'static str,
    source: String,
}

impl Example {
    fn read(path: &'static str) -> Self {
        let file = Path::new("../../crates/fret-host/examples").join(path);
        println!("cargo:rerun-if-changed={}", file.display());
        let source = fs::read_to_string(&file)
            .unwrap_or_else(|error| panic!("could not read {}: {error}", file.display()))
            .replace("\r\n", "\n");
        // Modules included from OUT_DIR need ordinary comments in place of inner doc comments.
        let source = source
            .split_inclusive('\n')
            .flat_map(|line| match line.strip_prefix("//!") {
                Some(doc) => ["//", doc],
                None => ["", line],
            })
            .collect();
        Self { path, source }
    }

    fn split_at_anchor<'a>(&self, source: &'a str, anchor: &str) -> (&'a str, &'a str) {
        let (before, after) = source
            .split_once(anchor)
            .unwrap_or_else(|| panic!("{}: missing anchor {anchor:?}", self.path));
        assert!(
            !after.contains(anchor),
            "{}: repeated anchor {anchor:?}",
            self.path
        );
        (before, after)
    }

    fn replace(&mut self, anchor: &str, replacement: &str) {
        let (before, after) = self.split_at_anchor(&self.source, anchor);
        self.source = [before, replacement, after].concat();
    }

    // Extract a block beginning at `start`, leaving the following item at `end` in place.
    fn take_before(&mut self, start: &str, end: &str) -> String {
        let (before, rest) = self.split_at_anchor(&self.source, start);
        let (body, after) = self.split_at_anchor(rest, end);
        let block = [start, body].concat();
        self.source = [before, end, after].concat();
        block
    }

    fn truncate_before(&mut self, anchor: &str) {
        self.source = self.split_at_anchor(&self.source, anchor).0.to_owned();
    }
}

fn game_state(
    path: &'static str,
    demo: &str,
    font_start: &str,
    font_end: &str,
    after_a11y: &str,
    source_from: &str,
    source_to: &str,
) -> Example {
    let mut source = Example::read(path);
    source.replace(
        &format!("const SOURCE: &str = include_str!(\"../../../../examples/{demo}.fret\");"),
        "",
    );
    source.take_before(font_start, font_end);
    source.take_before("    pub fn accessibility_action(", after_a11y);
    source.replace(
        "pub fn new()",
        "pub fn new(source: &str, text: TextLayoutCache)",
    );
    source.replace(source_from, source_to);
    source.replace("sync::Arc, ", "");
    source.replace("text::{Blob, TextLayoutCache}", "text::TextLayoutCache");
    source
}

fn phantom_gpu() -> String {
    let mut source = Example::read("phantom_hud/gpu.rs");
    source.truncate_before("#[cfg(test)]\n");
    source.replace(
        "renderer.register_external_texture(sprite.id, texture)?;",
        "renderer.register_external_texture_async(sprite.id, texture).await?;",
    );
    source.replace(
        "pub fn new(adapter: &wgpu::Adapter, format: wgpu::TextureFormat, hud: &Hud)",
        "pub async fn new(adapter: &wgpu::Adapter, device: wgpu::Device, queue: wgpu::Queue, format: wgpu::TextureFormat, hud: &Hud, surface: UiSurface)",
    );
    source.take_before(
        "        let (device, queue) =",
        "        let mut renderer =",
    );
    source.replace("        Ok(Self {", "        let mut gpu = Self {");
    source.replace(
        "            attachments: None,\n        })",
        "            attachments: None,\n        };\n        gpu.prepare_arena(hud, surface).await?;\n        Ok(gpu)",
    );
    source.replace(
        "self.renderer.register_external_texture(\n                ARENA_TEXTURE,",
        "self.renderer.register_external_texture_async(\n                ARENA_TEXTURE,",
    );
    source.replace(
        "            )?;\n            self.attachments =",
        "            ).await?;\n            self.attachments =",
    );
    let prepare = source.take_before("        let bounds = hud", "        let attachments =");
    source.replace(
        "    pub fn draw(",
        &format!(
            "    async fn prepare_arena(&mut self, hud: &Hud, surface: UiSurface) -> Result<()> {{\n{prepare}        Ok(())\n    }}\n\n    pub fn draw("
        ),
    );
    source.replace(
        "let [width, height] = size.map",
        "let [width, height] = attachments.size.map",
    );
    source.source
}

fn kingdoms_gpu() -> String {
    let mut source = Example::read("three_kingdoms_menu/gpu.rs");
    source.replace("use std::path::Path;\n\n", "");
    source.take_before("    /// Headless real-GPU", "}\n\nstruct StagePipeline");
    source.replace(
        "    pub fn new(\n        adapter: &wgpu::Adapter,",
        "    pub async fn new(\n        adapter: &wgpu::Adapter,\n        device: wgpu::Device,\n        queue: wgpu::Queue,",
    );
    source.replace(
        "        app: &Showcase,\n    ) -> Result<Self>",
        "        sprites: &[super::art::SpriteArt],\n    ) -> Result<Self>",
    );
    source.replace("for sprite in &app.sprites", "for sprite in sprites");
    source.take_before(
        "        let (device, queue) =",
        "        let mut renderer =",
    );
    source.replace(
        "renderer.register_external_texture(sprite.id, texture)?;",
        "renderer.register_external_texture_async(sprite.id, texture).await?;",
    );
    source.replace(
        "    pub fn draw(",
        r#"    pub async fn upload(&mut self, id: fret_render::TextureId, size: [u32; 2], rgba: &[u8]) -> Result<()> {
        let texture = upload_srgb_sprite(&self.device, &self.queue, Some("fret.three_kingdoms_menu.sprite"), size, &[rgba], TextureSamplerDesc::LINEAR)?;
        self.renderer.register_external_texture_async(id, texture).await?;
        Ok(())
    }

    pub fn draw("#,
    );
    source.source
}

fn studio_scene() -> String {
    let mut source = Example::read("editor/scene.rs");
    source.replace(
        "use fret_core::input::CursorIcon;\nuse fret_core::{InputEvent, InputResponse, NodeId, PointerButton, UiTree};\n",
        "",
    );
    source.replace("    CapturedPointer,\n", "");
    source.replace("    drag: Option<CapturedPointer>,\n", "");
    source.replace("            drag: None,\n", "");
    source.take_before("    pub fn input(", "    pub fn orbit(&mut self");
    source.take_before("#[cfg(test)]\n#[test]", "pub(super) struct SceneGpu {");
    source.replace(
        "    fn attachments(\n        device: &wgpu::Device,\n        renderer: &mut WgpuUiRenderer,\n        extent: [u32; 2],\n        replace: bool,\n    ) -> (wgpu::TextureView, wgpu::TextureView) {",
        "    async fn attachments(\n        device: &wgpu::Device,\n        renderer: &mut WgpuUiRenderer,\n        extent: [u32; 2],\n        replace: bool,\n    ) -> Result<(wgpu::TextureView, wgpu::TextureView), fret_wgpu::RenderError> {",
    );
    source.replace(
        "            renderer\n                .register_external_texture(TEXTURE, descriptor)\n                .expect(\"register scene texture\");",
        "            renderer\n                .register_external_texture_async(TEXTURE, descriptor)\n                .await?;",
    );
    source.replace(
        "        (view, depth)\n    }",
        "        Ok((view, depth))\n    }",
    );
    source.take_before("    pub fn resize(", "    pub fn new(");
    source.replace(
        "pub fn new(device: &wgpu::Device, renderer: &mut WgpuUiRenderer, extent: [u32; 2]) -> Self {",
        "pub async fn new(device: &wgpu::Device, renderer: &mut WgpuUiRenderer, extent: [u32; 2]) -> Result<Self, fret_wgpu::RenderError> {",
    );
    source.replace(
        "let (view, depth) = Self::attachments(device, renderer, extent, false);",
        "let (view, depth) = Self::attachments(device, renderer, extent, false).await?;",
    );
    source.replace(
        "        Self {\n            extent,\n            pipeline,",
        "        Ok(Self {\n            extent,\n            pipeline,",
    );
    source.replace(
        "            depth,\n        }",
        "            depth,\n        })",
    );
    source.replace(
        "    pub fn orbit(&mut self",
        r#"    pub fn zoom(&mut self, dy: f32) {
        self.distance = (self.distance * (dy * 0.0018).exp()).clamp(4.5, 18.0);
    }

    pub fn orbit(&mut self"#,
    );
    source.source
}

// Keep the native mount, input, masked odometers and volume bindings. Browser gestures
// supply impulses directly, so neither the OS window nor its Instant samples are needed.
fn water_tracker(out: &Path) {
    let mut tracker = Example::read("water_tracker/mod.rs");
    tracker.take_before("mod capture;", "use std::time");
    tracker.replace("{Duration, Instant}", "Duration");
    tracker.take_before("pub use capture::capture;", "pub type Result");
    tracker.replace("    inertia: pond::WindowInertia,", "");
    tracker.replace("            inertia: Default::default(),", "");
    tracker.take_before("    fn on_window_moved(", "    fn dispatch(");
    tracker.take_before("    fn new()", "        let source =");
    tracker.replace(
        "        let source =",
        "    fn new(text: TextLayoutCache) -> Result<Self> {\n        let source =",
    );
    tracker.take_before("        let mut text =", "        let mut tracker =");
    tracker.replace("            pond,", "            pond: Pond::new(),");
    tracker.replace("include_str!(\"scene.fret\")", "SCENE");
    tracker.truncate_before("#[cfg(test)]");
    fs::write(out.join("tracker.rs"), tracker.source).unwrap();
}

fn streaming_ui(out: &Path) {
    let mut planner = Example::read("streaming_ui/mod.rs");
    planner.take_before("mod capture;", "use std::");
    planner.take_before("    InputEvent,", "NodeId, PathId");
    planner.replace("UiAction, ", "");
    planner.take_before("    frame::SurfaceFrameInput,", "    runtime::");
    planner.take_before(
        "#[cfg(feature = \"backend-cpu\")]\nuse fret_host::",
        "use fret_syntax::",
    );
    planner.replace("pub use capture::capture;", "");
    planner.replace("include_str!(\"relocation.fret\")", "RELOCATION");
    planner.truncate_before("    fn fail(");
    planner.source.push_str("}\n");
    // The native compiler thread becomes a module worker. The UI still owns the
    // token clock, mount options, reconciliation and action handling.
    planner.take_before("    compiler: StreamingCompiler", "    boundaries: Vec");
    planner.take_before(
        "            compiler: compiler()?",
        "            boundaries:",
    );
    planner.take_before("        let mut text =", "        let mut planner =");
    planner.replace("fn new()", "fn new(text: TextLayoutCache)");
    planner.replace("output: &CompileOutput", "bytes: &[u8]");
    planner.take_before("        if !output", "            &Default::default(),");
    planner.replace(
        "            &Default::default(),",
        "        let bundle = FretBundle::from_fretb(bytes, &Default::default(),",
    );
    planner.take_before("    fn push_next(", "    fn status(");
    planner.take_before(
        "        if self.error.is_none()",
        "        if self.playing &&",
    );
    planner.replace(
        "changed |= self.push_next(ui)?;",
        "self.cursor += 1; changed = true;",
    );
    planner.take_before(
        "                self.compiler = compiler()?",
        "                self.cursor = 0;",
    );
    planner.replace("Complete · native UI", "Complete");
    // The web toolbar has three speeds. Keep the authored replay button in sync.
    planner.replace("fast: bool,", "speed: u32,");
    planner.replace("fast: false,", "speed: 36,");
    planner.replace("if self.fast { 60 } else { 30 }", "self.speed");
    planner.replace(
        "self.fast.into()",
        "format!(\"{} tokens/s\", self.speed).into()",
    );
    planner.replace(
        "self.fast = !self.fast",
        "self.speed = match self.speed { 18 => 36, 36 => 60, _ => 18 }",
    );
    fs::write(out.join("planner.rs"), planner.source).unwrap();
    let mut chrome = Example::read("streaming_ui/chrome.fret");
    chrome.replace("fast: Bool", "speed_label: String");
    chrome.replace("fast ? \"60 tokens/s\" : \"30 tokens/s\"", "speed_label");
    fs::write(out.join("chrome.fret"), chrome.source).unwrap();

    let mut stream = Example::read("streaming_ui/stream.rs");
    stream.take_before("use std::{", "pub struct Snapshot");
    stream.take_before("pub struct NativeStream", "pub fn snapshot(");
    stream.truncate_before("fn compile(");
    fs::write(out.join("snapshot.rs"), stream.source).unwrap();

    // Package the same registry snapshot for host tests and WASM. Inter comes from
    // the shared site font so it is cached independently of the module.
    let mut files = Vec::new();
    for name in ["fret-ui-app", "fret-ui-icons"] {
        let root = format!("registries/{name}");
        println!("cargo:rerun-if-changed=../../{root}");
        registry_files(&root, &mut |path| {
            if !path.ends_with("/InterVariable.ttf") && !path.ends_with(".lock") {
                files.push(format!(r#"({path:?}, include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../", {path:?})))"#));
            }
        });
    }
    files.sort_unstable();
    fs::write(out.join("registry.rs"), format!("&[{}]", files.join(",\n"))).unwrap();
}

fn registry_files(directory: &str, visit: &mut impl FnMut(&str)) {
    for entry in fs::read_dir(Path::new("../..").join(directory)).unwrap() {
        let entry = entry.unwrap();
        let path = format!("{directory}/{}", entry.file_name().to_str().unwrap());
        let kind = entry.file_type().unwrap();
        if kind.is_dir() {
            registry_files(&path, visit);
        } else if kind.is_file() {
            visit(&path);
        }
    }
}

fn compile_studio(out: &Path, name: &str, entry: &Example, tags: &[fret_data::patch::TagSpec]) {
    use fret_data::asset::AssetProvider;
    let mut package = fret_compiler::MemoryPackageFs::new();
    let assets = fret_ui_assets::BuiltinAssetProvider::new();
    for id in ["@fret_ui/app", "@fret_ui/studio", "@fret_ui/icons"] {
        let name = assets.package_roots().package_directory(id).unwrap();
        let root = format!("registries/{name}");
        println!("cargo:rerun-if-changed=../../{root}");
        registry_files(&root, &mut |path| {
            package.insert_bytes(path, fs::read(Path::new("../..").join(path)).unwrap());
        });
    }
    package.insert_text("studio/src/main.fret", &entry.source);
    let mut manifest = String::from(
        r#"[package]
name = "host_example"
version = "1.0.0"
role = "app"
entry = "src/main.fret"
[dependencies]
"#,
    );
    for id in ["app", "studio", "icons"] {
        if entry.source.contains(&format!(r#"from "@fret_ui/{id}""#)) {
            manifest.push_str(&format!(
                "\"@fret_ui/{id}\" = {{ path = \"../registries/fret-ui-{id}\" }}\n"
            ));
        }
    }
    package.insert_text("studio/fret.toml", manifest);
    let tags = [fret_base::CONTROL_TAGS, tags].concat();
    let names = fret_data::blueprint::host_tag_names(&tags);
    let output = fret_compiler::compile_package_with_host_tags(
        &package,
        "studio",
        None,
        &Default::default(),
        &names.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    assert!(
        output.diagnostics.is_empty(),
        "{}: {:?}",
        entry.path,
        output.diagnostics
    );
    fs::write(
        out.join(format!("{name}.fretb")),
        output.fretb.expect("workbench bundle"),
    )
    .unwrap();

    // Structured externs need the compiler's field order and relocated type IDs.
    let records = output
        .host_types
        .nominal
        .iter()
        .filter(|(_, ty)| ty.kind() == fret_loader::NominalTypeKind::Struct)
        .map(|(id, ty)| {
            let fields = ty
                .members()
                .iter()
                .map(|(field, _)| field)
                .collect::<Vec<_>>();
            format!("({id}, &{fields:?})")
        })
        .collect::<Vec<_>>();
    fs::write(
        out.join(format!("{name}_records.rs")),
        format!("&[{}]", records.join(",\n")),
    )
    .unwrap();

    // SVG payloads are separate from the verified bundle's digest table.
    let icons = output
        .icon_assets
        .iter()
        .map(|(digest, bytes)| format!("({digest:?}, &{bytes:?})"))
        .collect::<Vec<_>>();
    fs::write(
        out.join(format!("{name}_icons.rs")),
        format!("&[{}]", icons.join(",\n")),
    )
    .unwrap();
}

fn node_graph(out: &Path) {
    compile_studio(
        out,
        "graph",
        &Example::read("node_graph/workbench.fret"),
        &[fret_graph::GRAPH_CANVAS_TAG],
    );
    // Keep the catalog, card projections, commands and publication hook in the native example.
    // The web host supplies its own event loop and a portable texture producer.
    let mut app = Example::read("node_graph/app.rs");
    app.take_before("use super::{Result, jellyflow};", "use fret_base::");
    app.replace("paint::PaintOverlay, ", "");
    app.take_before(
        "#[cfg(feature = \"backend-wgpu\")]\nuse fret_graph::{",
        "use fret_render::Color;",
    );
    app.replace(
        "    #[cfg(feature = \"backend-wgpu\")]\n    preview: Option<Sphere>,\n",
        "",
    );
    app.replace(
        "    #[cfg(feature = \"backend-cpu\")]\n    cpu_preview: Option<Material>,\n",
        "",
    );
    app.replace(
        "            #[cfg(feature = \"backend-wgpu\")]\n            preview: None,\n",
        "",
    );
    app.replace(
        "            #[cfg(feature = \"backend-cpu\")]\n            cpu_preview: None,\n",
        "",
    );
    app.take_before(
        "impl HostApp for Workbench {",
        "    fn flush_surface_mounts(",
    );
    app.replace(
        "    fn flush_surface_mounts(\n        &mut self,\n        _: SurfaceId,",
        "impl Workbench {\n    fn flush_surface_mounts(&mut self,",
    );
    app.take_before("    fn on_actions(", "}\n\nfn fade(");
    app.take_before(
        "#[cfg(feature = \"backend-cpu\")]\nfn render_cpu_sphere(",
        "#[derive(Clone, Copy, PartialEq)]\npub(super) struct Material",
    );
    app.truncate_before("// The interactive window and offscreen captures");
    fs::write(out.join("workbench.rs"), app.source).unwrap();
}

fn dopesheet(out: &Path) {
    // Drive both lexical theme scopes from the same browser preference as the canvas.
    let mut pane = Example::read("dopesheet_editor/pane.fret");
    pane.replace(
        "extern readonly clock:",
        "extern readonly palette: String = \"ds.theme\"\n\nextern readonly clock:",
    );
    for prefix in ["studio", "studio_app"] {
        pane.replace(
            &format!("    {prefix}_dark,"),
            &format!("    {prefix}_dark,\n    {prefix}_light,\n    {prefix}_high_contrast,"),
        );
        pane.replace(&format!("apply: {prefix}_dark"), &format!(r#"apply: palette == "light" ? {prefix}_light : palette == "contrast" ? {prefix}_high_contrast : {prefix}_dark"#));
    }
    compile_studio(out, "dopesheet", &pane, fret_dopesheet::DOPESHEET_TAGS);

    // Reuse the native scene, capture ownership, keyboard presets and all inspector
    // actions. The browser owns a single resizable pane, without the dock or OS host.
    let mut editor = Example::read("dopesheet_editor/editor.rs");
    editor.take_before("use dockspace::", "use fret_base::");
    editor.take_before("#[cfg(any(test, feature = \"backend-wgpu\", feature = \"backend-cpu\"))]\nuse fret_canvas::", "use fret_core::");
    editor.replace(
        "behaviors::{KeepLifecycle, MotionProperty},",
        "behaviors::MotionProperty,",
    );
    editor.replace("text::{Blob, TextLayoutCache}", "text::TextLayoutCache");
    editor.replace("patch::MountOptions,", "");
    editor.replace(
        "#[cfg(any(test, feature = \"backend-wgpu\", feature = \"backend-cpu\"))]\nuse fret_data::frame::SurfaceFrameInput;\n",
        "use fret_data::frame::SurfaceFrameInput;\n",
    );
    editor.replace("BlueprintError, DataStore", "DataStore");
    editor.take_before(
        "#[cfg(feature = \"backend-wgpu\")]\nuse fret_host::",
        "use fret_render::",
    );
    editor.take_before("use std::sync::Arc;", "const GRAPH:");
    editor.take_before("const WIDTH:", "fn document()");
    editor.take_before("struct Editor {", "fn publish_tools(");
    editor.take_before("fn dock(", "impl PaintOverlay for Editor");
    editor.take_before("impl Editor {\n    fn refresh(", "    fn route(");
    editor.replace("    fn route(", "impl Editor {\n    fn route(");
    editor.truncate_before("impl HostApp for Editor");
    editor.replace("InputEvent::Wheel { point, .. } | InputEvent::TrackpadScroll { point, .. }", "InputEvent::Pinch { position: point, .. } | InputEvent::Wheel { point, .. } | InputEvent::TrackpadScroll { point, .. }");
    fs::write(out.join("dopesheet_editor.rs"), editor.source).unwrap();
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let out = env::var_os("OUT_DIR").expect("Cargo output directory");
    let out = Path::new(&out);
    node_graph(out);
    dopesheet(out);
    let path = "src/table/workbench.fret";
    println!("cargo:rerun-if-changed={path}");
    let table = Example {
        path,
        source: fs::read_to_string(path).expect("table workbench"),
    };
    compile_studio(
        out,
        "table",
        &table,
        &[fret_table::DATA_TABLE_TAG, fret_grid::DATA_GRID_TAG],
    );
    water_tracker(out);
    streaming_ui(out);
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        return;
    }

    let mut phantom = game_state(
        "phantom_hud/hud.rs",
        "phantom_hud",
        "        let mut text = TextLayoutCache::new();",
        "        let find =",
        "    pub fn set_reduced_motion",
        "\"phantom_hud\",\n            SOURCE,",
        "\"phantom_hud\",\n            source,",
    );
    phantom.replace(
        "#[path = \"../support/sprite_bundle.rs\"]\nmod sprite_bundle;\nuse sprite_bundle::{SpriteBundle, encode_png};",
        "use super::sprite_bundle::{self, SpriteBundle, encode_png};",
    );
    phantom.truncate_before("#[cfg(test)]\nmod tests {");
    let mut kingdoms = game_state(
        "three_kingdoms_menu/state.rs",
        "three_kingdoms_menu",
        "        // Enable system fonts",
        "        let _stage_slot",
        "    fn surface_runtime",
        "\"three_kingdoms_menu\", SOURCE,",
        "\"three_kingdoms_menu\", source,",
    );
    kingdoms.truncate_before("#[cfg(test)]\nmod tests {");
    kingdoms.take_before("    pub fn wake_demand(", "    fn advance_motion(");
    kingdoms.replace("    WakeDemand,\n", "");
    kingdoms.replace(
        "let art::SceneArt { sprites, pngs } = art::load_all_sprites()?;",
        "let art::SceneArt { sprites, pngs } = art::browser_scene_art()?;",
    );
    let mut art = Example::read("three_kingdoms_menu/art.rs");
    art.truncate_before("pub(super) fn load_all_sprites(");
    art.take_before("fn decode_png(", "fn point_in_poly(");
    if art.source.contains("use std::io::Cursor;\n\n") {
        art.replace("use std::io::Cursor;\n\n", "");
    }
    let art = art.source;
    let art = format!(
        r#"{art}pub(super) fn procedural_sprites() -> Vec<SpriteArt> {{
    vec![render_gold_crown(), render_swallowtail_ribbon()]
}}

pub(super) fn browser_scene_art() -> Result<SceneArt, Box<dyn std::error::Error>> {{
    let baked = [
        TEX_ZY_F1, TEX_ZY_F2, TEX_ZY_F3, TEX_ZY_F4,
        TEX_LU_BU_ACTION, TEX_ZHUGE_ACTION, TEX_DIAOCHAN_ACTION,
        TEX_ZY_INSPECT, TEX_LU_BU_INSPECT, TEX_ZHUGE_INSPECT, TEX_DIAOCHAN_INSPECT,
        TEX_AVATAR_ZY, TEX_AVATAR_LU_BU, TEX_AVATAR_ZHUGE, TEX_AVATAR_DIAOCHAN,
        TEX_CREST_ZY, TEX_CREST_LU_BU, TEX_CREST_ZHUGE, TEX_CREST_DIAOCHAN,
        TEX_STAMP_EQUIPPED,
        TEX_FX_PIERCE, TEX_FX_FIRE, TEX_FX_THUNDER, TEX_FX_HEAL, TEX_FX_GUARD, TEX_FX_SWIFT,
    ];
    let mut pngs: Vec<(TextureId, Vec<u8>)> = Vec::with_capacity(baked.len() + 2);
    for id in baked {{
        // Distinct 1x1 pixel per TextureId avoids blake3 digest collisions in the asset table.
        let pixel = [(id.0 & 0xff) as u8, ((id.0 >> 8) & 0xff) as u8, 0, 255];
        pngs.push((id, super::sprite_bundle::encode_png([1, 1], &pixel)?));
    }}
    let sprites = procedural_sprites();
    for sprite in &sprites {{
        pngs.push((sprite.id, super::sprite_bundle::encode_png(sprite.size, &sprite.rgba)?));
    }}
    Ok(SceneArt {{ sprites, pngs }})
}}
"#
    );

    for (name, source) in [
        (
            "sprite_bundle.rs",
            Example::read("support/sprite_bundle.rs").source,
        ),
        ("phantom_hud.rs", phantom.source),
        ("phantom_gpu.rs", phantom_gpu()),
        ("arena.wgsl", Example::read("phantom_hud/arena.wgsl").source),
        ("kingdoms_state.rs", kingdoms.source),
        ("kingdoms_art.rs", art),
        ("kingdoms_gpu.rs", kingdoms_gpu()),
        (
            "stage.wgsl",
            Example::read("three_kingdoms_menu/stage.wgsl").source,
        ),
        ("studio_scene.rs", studio_scene()),
    ] {
        let path = out.join(name);
        fs::write(&path, source)
            .unwrap_or_else(|error| panic!("could not write {}: {error}", path.display()));
    }
}
