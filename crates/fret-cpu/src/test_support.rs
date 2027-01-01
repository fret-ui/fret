//! Software references for the canonical cross-backend DrawList scenes.

use fret_render::{
    DamageRegion, font_resolver,
    test_support::{SIZE, Scene, TEXTURE_ID},
};

use crate::{CpuSampler, CpuTarget, CpuTexture, CpuTextureAddress, CpuUiRenderer};

/// Renders the scene into straight sRGB and checks the reference pixel probes.
pub fn render_scene(scene: &Scene) -> Vec<[u8; 4]> {
    let mut cpu = CpuUiRenderer::new();
    if let Some(image) = scene.texture() {
        let [width, height] = image.extent();
        let address = if image.repeats() {
            CpuTextureAddress::Repeat
        } else {
            CpuTextureAddress::ClampToEdge
        };
        cpu.register_texture(
            TEXTURE_ID,
            CpuTexture::from_rgba8(width, height, image.texels())
                .unwrap()
                .with_sampler(CpuSampler {
                    address: [address; 2],
                    ..CpuSampler::default()
                }),
        );
    }
    let [width, height] = SIZE;
    let mut pixels = vec![[0; 4]; (width * height) as usize];
    let stats = cpu
        .render(
            scene.draw_list(),
            CpuTarget {
                pixels: crate::Pixels::Bytes(pixels.as_flattened_mut()),
                width,
                height,
                stride: width as usize * 4,
                format: Default::default(),
                scale_factor: 1.0,
            },
            DamageRegion::FULL,
            &font_resolver(|_| None),
        )
        .unwrap();
    assert_eq!(
        stats.commands_drawn,
        scene.instance_count() as usize,
        "{}",
        scene.case().name()
    );
    assert_eq!(
        stats.missing_textures + stats.unsupported_commands + stats.unsupported_transforms,
        0,
        "{stats:?}"
    );
    scene.case().assert_cpu_pixels(&pixels);
    pixels
}

#[cfg(test)]
mod tests {
    #[test]
    fn draw_list_parity_matrix_has_the_expected_cpu_pixels() {
        for &case in fret_render::test_support::CASES {
            super::render_scene(&case.build());
        }
    }
}
