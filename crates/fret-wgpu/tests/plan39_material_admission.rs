#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use fret_render::{DrawList, MaterialAdmissionError, MaterialAdmissionPolicy, Rect, UiSurface};
use fret_wgpu::{
    PassTargetKey, UiPassState, UiRenderPass, WgpuUiRenderer,
    test_support::{OffscreenTarget, headless_gpu, noop_gpu, read_pixels, record_offscreen},
};

const NAME: &str = "@test/admitted-material";
const SIZE: [u32; 2] = [16, 16];
const TARGET: PassTargetKey = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
const SURFACE: UiSurface = UiSurface::Offscreen {
    width: SIZE[0] as f32,
    height: SIZE[1] as f32,
    scale_factor: 1.0,
};

const V1: &str = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@payload(gain, 0, 4)
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let coverage = fret_clip_coverage(input, item.clip);
    let gain = fret_material_payload_vec4(item, 0u).x;
    let color = vec4f(1.0, 0.0, 0.0, 1.0);
    return fret_target_color(color * gain * coverage * item.opacity);
}
";

fn render(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &WgpuUiRenderer,
    state: &UiPassState,
) -> Vec<[u8; 4]> {
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("fret.wgpu.material.admission_test"),
    });
    let readback = record_offscreen(
        device,
        &mut encoder,
        OffscreenTarget::new(SIZE, TARGET),
        |pass| renderer.render_screen(state, &mut UiRenderPass::new(pass, SIZE)),
    )
    .unwrap();
    read_pixels(device, queue.submit([encoder.finish()]), &readback)
}

#[test]
fn rejected_updates_keep_the_old_pipeline_generation_and_pixels() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let policy = MaterialAdmissionPolicy::default();
    let forbidden = format!("@group(0) @binding(3) var<uniform> forbidden: f32;\n{V1}");
    let rejected = renderer
        .admit_custom_material_wgsl(NAME, TARGET, &forbidden, &[], &policy)
        .unwrap_err();
    assert_eq!(rejected.retained_previous_generation(), None);
    assert_eq!(rejected.generation(), 0);
    assert_eq!(renderer.material_id(NAME), None);

    let (id, first) = renderer
        .admit_custom_material_wgsl(NAME, TARGET, V1, &[], &policy)
        .unwrap();
    assert!(first.admitted());
    assert_eq!(first.material_name(), NAME);
    assert_eq!(first.error(), None);
    assert_eq!(first.generation(), 1);
    assert_eq!(first.retained_previous_generation(), None);
    assert_eq!(renderer.material_generation(id), Some(1));
    assert_eq!(
        renderer.last_known_good_digest(id, TARGET),
        Some(first.digest())
    );

    let mut list = DrawList::new();
    list.push_material(
        Rect::new(2.0, 2.0, 12.0, 12.0),
        id,
        &1.0_f32.to_le_bytes(),
        1.0,
        4,
    );
    let mut state = renderer.create_pass_state();
    let stats = renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(stats.custom_materials, 1);
    let pixels = render(&device, &queue, &renderer, &state);
    let center = 8 * SIZE[0] as usize + 8;
    assert_eq!(pixels[center], [255, 0, 0, 255]);
    assert_eq!(pixels[0], [0; 4]);

    let missing_layout = format!("@group(1) @binding(0) var<uniform> extra: f32;\n{V1}");
    let invalid_wgsl = V1.replace("vec4f(1.0, 0.0, 0.0, 1.0)", "");
    for (case, candidate) in [
        ("static policy", forbidden),
        ("missing layout", missing_layout),
        ("WGSL compilation", invalid_wgsl),
    ] {
        let rejected = renderer
            .admit_custom_material_wgsl(NAME, TARGET, &candidate, &[], &policy)
            .unwrap_err();
        match case {
            "static policy" => assert_eq!(
                rejected.error(),
                Some(&MaterialAdmissionError::ForbiddenGroupZeroDeclaration { binding: 3 })
            ),
            "missing layout" => assert!(matches!(
                rejected.error(),
                Some(MaterialAdmissionError::LayoutMismatch { .. })
            )),
            _ => assert!(
                matches!(rejected.error(), Some(MaterialAdmissionError::CompilationFailed(detail)) if detail.contains("fret.wgpu.material.shader")),
                "{rejected:?}"
            ),
        }
        assert!(!rejected.admitted(), "{case}");
        assert_eq!(rejected.retained_previous_generation(), Some(1), "{case}");
        assert_eq!(renderer.material_generation(id), Some(1), "{case}");
        assert_eq!(
            renderer.last_known_good_digest(id, TARGET),
            Some(first.digest()),
            "{case}"
        );
        assert_eq!(render(&device, &queue, &renderer, &state), pixels, "{case}");
        let stats = renderer
            .prepare(&mut state, &queue, &list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(stats.instance_upload_bytes, 0, "{case}");
    }

    let v2 = V1.replace("vec4f(1.0, 0.0, 0.0, 1.0)", "vec4f(0.0, 1.0, 0.0, 1.0)");
    let (same_id, second) = pollster::block_on(renderer.admit_custom_material_wgsl_async(
        NAME,
        TARGET,
        &v2,
        &[],
        &policy,
    ))
    .unwrap();
    assert_eq!(same_id, id);
    assert!(second.admitted());
    assert_eq!(second.generation(), 2);
    assert_ne!(second.digest(), first.digest());
    assert_eq!(renderer.material_generation(id), Some(2));
    assert_eq!(
        renderer.last_known_good_digest(id, TARGET),
        Some(second.digest())
    );
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let updated = render(&device, &queue, &renderer, &state);
    assert_eq!(updated[center], [0, 255, 0, 255]);
    assert_eq!(updated[0], [0; 4]);
}

#[test]
fn target_generations_survive_layout_validation_errors_and_retire_with_the_id() {
    let (adapter, device, _) = noop_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let policy = MaterialAdmissionPolicy::default();
    let other_target = TARGET.with_color_format(wgpu::TextureFormat::Rgba8UnormSrgb);
    let (id, first) = renderer
        .admit_custom_material_wgsl(NAME, TARGET, V1, &[], &policy)
        .unwrap();
    let (other_id, other) = renderer
        .admit_custom_material_wgsl(NAME, other_target, V1, &[], &policy)
        .unwrap();
    assert_eq!(other_id, id);
    assert_eq!((first.generation(), other.generation()), (1, 2));

    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("fret.wgpu.material.empty_test_layout"),
        entries: &[],
    });
    let incompatible = format!(
        "@group(1) @binding(0) var<uniform> extra: f32;\n{}",
        V1.replace("* gain *", "* extra *")
    );
    let rejected = renderer
        .admit_custom_material_wgsl(NAME, TARGET, &incompatible, &[&layout], &policy)
        .unwrap_err();
    assert!(matches!(
        rejected.error(),
        Some(MaterialAdmissionError::CompilationFailed(_))
    ));
    assert_eq!(rejected.retained_previous_generation(), Some(1));
    assert_eq!(renderer.material_generation(id), Some(2));
    assert_eq!(
        renderer.last_known_good_digest(id, TARGET),
        Some(first.digest())
    );
    assert_eq!(
        renderer.last_known_good_digest(id, other_target),
        Some(other.digest())
    );

    assert!(renderer.unregister_material(id));
    assert_eq!(renderer.material_generation(id), None);
    assert_eq!(renderer.last_known_good_digest(id, TARGET), None);
    assert_eq!(renderer.last_known_good_digest(id, other_target), None);
}
