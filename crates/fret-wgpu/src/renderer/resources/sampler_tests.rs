use super::TextureSamplerDesc;

#[test]
fn anisotropy_is_clamped_without_changing_filters() {
    let trilinear = TextureSamplerDesc {
        mipmap_filter: wgpu::MipmapFilterMode::Linear,
        ..TextureSamplerDesc::LINEAR
    };
    for (requested, expected) in [(0, 1), (1, 1), (8, 8), (u16::MAX, 16)] {
        let sampler = TextureSamplerDesc {
            anisotropy_clamp: requested,
            ..trilinear
        };
        assert_eq!(
            sampler.normalized(true),
            TextureSamplerDesc {
                anisotropy_clamp: expected,
                ..trilinear
            }
        );
        assert_eq!(sampler.normalized(false), trilinear);
    }
    assert_eq!(TextureSamplerDesc::default().anisotropy_clamp, 1);
    for sampler in [
        TextureSamplerDesc::LINEAR,
        TextureSamplerDesc {
            min_filter: wgpu::FilterMode::Nearest,
            ..trilinear
        },
        TextureSamplerDesc {
            mag_filter: wgpu::FilterMode::Nearest,
            ..trilinear
        },
    ] {
        assert_eq!(
            TextureSamplerDesc {
                anisotropy_clamp: 8,
                ..sampler
            }
            .normalized(true),
            sampler
        );
    }
}
