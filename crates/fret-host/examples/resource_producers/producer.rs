use super::*;
use fret_data::atlas::{AtlasCompression, ResourceMap};
use fret_render::{AlphaMode, ColorTransfer};
use fret_wgpu::{ExternalTextureDesc, TextureSamplerDesc, WgpuUiRenderer};
use wgpu::{Features, TextureFormat};

pub const RGBA: TextureFormat = TextureFormat::Rgba8UnormSrgb;

pub fn compression(features: Features) -> Option<AtlasCompression> {
    if features.contains(Features::TEXTURE_COMPRESSION_BC) {
        Some(AtlasCompression::Bc7)
    } else if features.contains(Features::TEXTURE_COMPRESSION_ASTC) {
        Some(AtlasCompression::Astc { block: [4, 4] })
    } else {
        None
    }
}

// A tiny stand-in for three pre-cooked variants of the same 32 x 16 page.
// All three use identical texel coordinates. Each tile is a solid 4 x 4 block.
fn page_bytes(codec: Option<AtlasCompression>) -> (TextureFormat, Vec<u8>) {
    let format = match codec {
        Some(AtlasCompression::Bc7) => TextureFormat::Bc7RgbaUnormSrgb,
        Some(AtlasCompression::Astc { .. }) => TextureFormat::Astc {
            block: wgpu::AstcBlock::B4x4,
            channel: wgpu::AstcChannel::UnormSrgb,
        },
        None => RGBA,
    };
    let mut bytes = Vec::new();
    let stride = if codec.is_some() { 4 } else { 1 };
    for y in (0..16).step_by(stride) {
        for x in (0..32).step_by(stride) {
            let color: [u8; 4] = match (x / 4, y / 4) {
                (1..=2, 1..=2) => [18, 55, 85, 255],
                (0..=3, _) => [84, 220, 192, 255],
                (5..=6, 1..=2) => [24, 43, 70, 255],
                _ => [64, 97, 141, 255],
            };
            match codec {
                None => bytes.extend(color),
                Some(AtlasCompression::Bc7) => {
                    // Mode 6, equal endpoints with opaque p-bits, all indices zero.
                    let mut block = 1u128 << 6 | 3u128 << 63;
                    for (i, c) in color.into_iter().enumerate() {
                        block |= (u128::from(c >> 1) * 129) << (7 + 14 * i);
                    }
                    bytes.extend(block.to_le_bytes());
                }
                Some(AtlasCompression::Astc { .. }) => {
                    bytes.extend([0xfc, 0xfd, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
                    for c in color {
                        bytes.extend([c, c]);
                    }
                }
            }
        }
    }
    (format, bytes)
}

impl Console {
    pub fn atlas(
        &mut self,
        codec: Option<AtlasCompression>,
        register: impl FnOnce(TextureFormat, &[u8]) -> Result<TextureId>,
    ) -> Result<()> {
        let map = ResourceMap::from_tex_packer(&AssetUri::new("asset://ui/atlas.json")?, br#"{
            "pages":[{"id":0,"width":32,"height":16,"image":"page","frames":[
                {"key":"badge","frame":{"x":0,"y":0,"w":16,"h":16}},
                {"key":"panel","frame":{"x":16,"y":0,"w":16,"h":16},"nineSlice":{"left":4,"top":4,"right":4,"bottom":4}}
            ]}]}"#)?;
        let badge = match codec {
            Some(codec) => map.compressed_texture(&self.badge, "badge", codec)?,
            None => map.sprite_texture(&self.badge, "badge")?,
        };
        let panel = map.nine_patch_texture(&self.panel, "panel")?;
        assert_eq!(badge.page(), panel.page());
        let (format, bytes) = page_bytes(codec);
        let id = register(format, &bytes)?;
        for (name, asset) in [("badge", badge), ("panel", panel)] {
            let node = self.mount.named_node(name).unwrap();
            let mut runtime = self.session.runtime();
            let (tree, store) = runtime.frame.tree_store_mut();
            let owner = tree.occupant_id(node).unwrap();
            if !asset.bind_region(tree, owner, TextureResolution::Loading)? {
                return Err("atlas binding changed during upload".into());
            }
            let _ = store.set_texture_resolution(asset.uri(), TextureResolution::Ready(id));
        }
        self.flush();
        Ok(())
    }
}

pub struct Gpu {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub renderer: WgpuUiRenderer,
    next_id: u32,
}

impl Gpu {
    pub fn new() -> Result<Self> {
        let adapter =
            pollster::block_on(wgpu::Instance::default().request_adapter(&Default::default()))?;
        let required_features = adapter.features()
            & (Features::TEXTURE_COMPRESSION_BC | Features::TEXTURE_COMPRESSION_ASTC);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                required_features,
                ..Default::default()
            }))?;
        let renderer = WgpuUiRenderer::new(&device, &adapter)?;
        Ok(Self {
            device,
            queue,
            renderer,
            next_id: 0,
        })
    }

    pub fn texture(
        &self,
        [width, height]: [u32; 2],
        format: TextureFormat,
        usage: wgpu::TextureUsages,
    ) -> wgpu::Texture {
        self.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("resource producer"),
            size: wgpu::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
            texture_binding_view_dimension: None,
        })
    }

    fn register(&mut self, texture: wgpu::Texture) -> Result<TextureId> {
        self.next_id += 1;
        let id = TextureId(self.next_id);
        self.renderer.register_external_texture(
            id,
            ExternalTextureDesc::from_texture(
                texture,
                ColorTransfer::Linear,
                AlphaMode::Straight,
                TextureSamplerDesc::LINEAR,
            ),
        )?;
        Ok(id)
    }

    pub fn upload(
        &mut self,
        size: [u32; 2],
        format: TextureFormat,
        bytes: &[u8],
    ) -> Result<TextureId> {
        let texture = self.texture(
            size,
            format,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        );
        let row = size[0] / format.block_dimensions().0 * format.block_copy_size(None).unwrap();
        self.queue.write_texture(
            texture.as_image_copy(),
            bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
            texture.size(),
        );
        self.register(texture)
    }

    pub fn preview(&mut self, size: [u32; 2]) -> Result<TextureId> {
        let texture = self.texture(
            size,
            RGBA,
            wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let mut encoder = self.device.create_command_encoder(&Default::default());
        // A game would record its camera pass here.
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &texture.create_view(&Default::default()),
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color {
                        r: 0.04,
                        g: 0.2,
                        b: 0.4,
                        a: 1.0,
                    }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            ..Default::default()
        });
        self.queue.submit([encoder.finish()]);
        self.register(texture)
    }
}
