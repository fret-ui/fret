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
    source.replace(
        "        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;\n",
        "",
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
    source.replace(
        "        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))?;\n",
        "",
    );
    source.replace(
        "renderer.register_external_texture(sprite.id, texture)?;",
        "renderer.register_external_texture_async(sprite.id, texture).await?;",
    );
    source.replace(
        "    pub fn draw(",
        r#"    pub async fn upload(&mut self, id: fret_render::TextureId, size: [u32; 2], rgba: &[u8]) -> Result<()> {
        let texture = upload_srgb_sprite(&self.device, &self.queue, Some("Three Kingdoms sprite"), size, &[rgba], TextureSamplerDesc::LINEAR)?;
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

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    if env::var("CARGO_CFG_TARGET_ARCH").as_deref() != Ok("wasm32") {
        return;
    }
    let out = env::var_os("OUT_DIR").expect("Cargo output directory");
    let out = Path::new(&out);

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
    phantom.replace(", PointerPhase", "");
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
    art.replace("use std::io::Cursor;\n\n", "");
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
