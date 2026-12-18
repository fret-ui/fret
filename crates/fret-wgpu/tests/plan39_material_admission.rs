#![cfg(not(target_arch = "wasm32"))]
#![forbid(unsafe_code)]

use fret_render::{
    ClipShape, Corners, DrawCmd, DrawList, MaterialAdmissionError, MaterialAdmissionPolicy, Rect,
    ShaderFeatureFlags, ShaderModuleSource, UiSurface,
};
use fret_wgpu::{
    PassTargetKey, RenderError, UiPassState, UiRenderPass, WgpuUiRenderer,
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

#[test]
fn checked_layout_rejection_happens_before_compile_and_preserves_lkg() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let policy = MaterialAdmissionPolicy::default();
    let (id, first) = renderer
        .admit_custom_material_wgsl_checked(NAME, TARGET, V1, &[], &policy, |reflection| {
            let [gain] = reflection.payload_fields() else {
                return Err("expected single gain payload field".into());
            };
            if (gain.name(), gain.offset_bytes(), gain.size_bytes()) != ("gain", 0, 4) {
                return Err("gain payload descriptor mismatch".into());
            }
            Ok(())
        })
        .unwrap();
    assert_eq!(first.generation(), 1);

    let mut list = DrawList::new();
    list.push_material(
        Rect::new(2.0, 2.0, 12.0, 12.0),
        id,
        &1.0_f32.to_le_bytes(),
        1.0,
        4,
    );
    let mut state = renderer.create_pass_state();
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let center = 8 * SIZE[0] as usize + 8;
    let baseline = render(&device, &queue, &renderer, &state);
    assert_eq!(baseline[center], [255, 0, 0, 255]);

    // A candidate with a WGSL type error AND mismatched layout must fail layout validation
    // before GPU shader compilation runs, leaving the LKG pipeline untouched.
    let bad_layout_and_wgsl = V1
        .replace("@payload(gain, 0, 4)", "@payload(gain, 16, 4)")
        .replace("vec4f(1.0, 0.0, 0.0, 1.0)", "1u");
    let rejected = renderer
        .admit_custom_material_wgsl_checked(
            NAME,
            TARGET,
            &bad_layout_and_wgsl,
            &[],
            &policy,
            |reflection| {
                let matches = reflection
                    .payload_fields()
                    .iter()
                    .any(|f| f.name() == "gain" && f.offset_bytes() == 0 && f.size_bytes() == 4);
                if !matches {
                    return Err("payload field gain moved from offset 0".into());
                }
                Ok(())
            },
        )
        .unwrap_err();
    assert!(matches!(
        rejected.error(),
        Some(MaterialAdmissionError::LayoutMismatch { detail, .. })
            if detail == "payload field gain moved from offset 0"
    ));
    assert_eq!(rejected.retained_previous_generation(), Some(1));
    assert_eq!(renderer.material_generation(id), Some(1));
    assert_eq!(
        renderer.last_known_good_digest(id, TARGET),
        Some(first.digest())
    );
    assert_eq!(render(&device, &queue, &renderer, &state), baseline);

    let v2 = V1.replace("vec4f(1.0, 0.0, 0.0, 1.0)", "vec4f(0.0, 1.0, 0.0, 1.0)");
    let (same_id, second) = pollster::block_on(renderer.admit_custom_material_wgsl_checked_async(
        NAME,
        TARGET,
        &v2,
        &[],
        &policy,
        |reflection| {
            if reflection.payload_fields().len() == 1 {
                Ok(())
            } else {
                Err("unexpected payload fields".into())
            }
        },
    ))
    .unwrap();
    assert_eq!(same_id, id);
    assert_eq!(second.generation(), 2);
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(
        render(&device, &queue, &renderer, &state)[center],
        [0, 255, 0, 255]
    );
}

#[test]
fn wesl_admission_links_modules_checks_layout_and_retains_lkg() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let policy = MaterialAdmissionPolicy::default();
    const WESL_NAME: &str = "@test/wesl-material";
    let main_src = r"
import fret::prelude;
import hud::palette::{swatch};
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@payload(gain, 0, 4)
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let coverage = fret_clip_coverage(input, item.clip);
    let gain = fret_material_payload_vec4(item, 0u).x;
    return fret_target_color(swatch() * gain * coverage * item.opacity);
}
";
    let red_palette = "fn swatch() -> vec4f { return vec4f(1.0, 0.0, 0.0, 1.0); }";
    let blue_palette = "fn swatch() -> vec4f { return vec4f(0.0, 0.0, 1.0, 1.0); }";
    let v1_modules = [
        ShaderModuleSource::new("hud::main", main_src),
        ShaderModuleSource::new("hud::palette", red_palette),
    ];

    let (id, first) = renderer
        .admit_custom_material_wesl(
            WESL_NAME,
            TARGET,
            &v1_modules,
            "hud::main",
            ShaderFeatureFlags::default(),
            &[],
            &policy,
        )
        .unwrap();
    assert!(first.admitted());
    assert_eq!(first.generation(), 1);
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
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    let center = 8 * SIZE[0] as usize + 8;
    let red_pixels = render(&device, &queue, &renderer, &state);
    assert_eq!(red_pixels[center], [255, 0, 0, 255]);

    let v2_modules = [
        ShaderModuleSource::new("hud::main", main_src),
        ShaderModuleSource::new("hud::palette", blue_palette),
    ];
    let rejected = renderer
        .admit_custom_material_wesl_checked(
            WESL_NAME,
            TARGET,
            &v2_modules,
            "hud::main",
            ShaderFeatureFlags::default(),
            &[],
            &policy,
            |_| Err("host layout digest mismatch".into()),
        )
        .unwrap_err();
    assert!(matches!(
        rejected.error(),
        Some(MaterialAdmissionError::LayoutMismatch { detail, .. })
            if detail == "host layout digest mismatch"
    ));
    assert_eq!(rejected.retained_previous_generation(), Some(1));
    assert_eq!(
        renderer.last_known_good_digest(id, TARGET),
        Some(first.digest())
    );
    assert_eq!(render(&device, &queue, &renderer, &state), red_pixels);

    let (same_id, second) = pollster::block_on(renderer.admit_custom_material_wesl_checked_async(
        WESL_NAME,
        TARGET,
        &v2_modules,
        "hud::main",
        ShaderFeatureFlags::default(),
        &[],
        &policy,
        |reflection| {
            let [gain] = reflection.payload_fields() else {
                return Err("missing gain field".into());
            };
            if gain.name() == "gain" && gain.offset_bytes() == 0 && gain.size_bytes() == 4 {
                Ok(())
            } else {
                Err("unexpected gain layout".into())
            }
        },
    ))
    .unwrap();
    assert_eq!(same_id, id);
    assert_eq!(second.generation(), 2);
    assert_ne!(second.digest(), first.digest());
    renderer
        .prepare(&mut state, &queue, &list, TARGET, SURFACE)
        .unwrap();
    assert_eq!(
        render(&device, &queue, &renderer, &state)[center],
        [0, 0, 255, 255]
    );
}

#[test]
fn admitted_materials_verify_fragment_clip_reachability_and_keep_rect_scissor_defense() {
    let (adapter, device, queue) = headless_gpu();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let policy = MaterialAdmissionPolicy::default();

    // Calling fret_clip_coverage only inside an unused helper must not mark shader_clipped.
    let dead_clip_shader = r"
fn unused_helper(input: FretVertex) -> f32 {
    return fret_clip_coverage(input, fret_instances[input.instance].clip);
}
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    return vec4f(1.0, 0.0, 0.0, 1.0);
}
";
    let (dead_id, _) = renderer
        .admit_custom_material_wgsl("@test/dead-clip", TARGET, dead_clip_shader, &[], &policy)
        .unwrap();
    let mut rounded_list = DrawList::new();
    rounded_list.push(DrawCmd::PushClip(ClipShape::new(
        Rect::new(2.0, 2.0, 12.0, 12.0),
        Corners::all(4.0),
    )));
    rounded_list.push_material(Rect::new(0.0, 0.0, 16.0, 16.0), dead_id, &[], 1.0, 4);
    rounded_list.push(DrawCmd::PopClip);
    let mut state = renderer.create_pass_state();
    assert!(matches!(
        renderer.prepare(&mut state, &queue, &rounded_list, TARGET, SURFACE),
        Err(RenderError::ShapedMaterialRequiresShaderClip(id)) if id == dead_id
    ));

    // Even when fs_main calls fret_clip_coverage and ignores its return value, hardware
    // rectangular scissor must still clip screen-aligned rectangular clips as defense-in-depth.
    let ignoring_clip_shader = r"
@vertex fn vs_main(@builtin(vertex_index) v: u32, @builtin(instance_index) i: u32) -> FretVertex {
    return fret_quad_vertex(v, i, 0.0);
}
@fragment fn fs_main(input: FretVertex) -> @location(0) vec4f {
    let item = fret_instances[input.instance];
    let ignored = fret_clip_coverage(input, item.clip);
    return vec4f(1.0 + ignored * 0.0, 0.0, 0.0, 1.0);
}
";
    let (defended_id, _) = renderer
        .admit_custom_material_wgsl(
            "@test/defended-clip",
            TARGET,
            ignoring_clip_shader,
            &[],
            &policy,
        )
        .unwrap();
    let mut rect_clip_list = DrawList::new();
    rect_clip_list.push(DrawCmd::PushClip(ClipShape::rect(Rect::new(
        4.0, 4.0, 8.0, 8.0,
    ))));
    rect_clip_list.push_material(Rect::new(0.0, 0.0, 16.0, 16.0), defended_id, &[], 1.0, 4);
    rect_clip_list.push(DrawCmd::PopClip);
    renderer
        .prepare(&mut state, &queue, &rect_clip_list, TARGET, SURFACE)
        .unwrap();
    let pixels = render(&device, &queue, &renderer, &state);
    assert_eq!(pixels[8 * SIZE[0] as usize + 8], [255, 0, 0, 255]);
    assert_eq!(pixels[0], [0; 4]);
    assert_eq!(pixels[14 * SIZE[0] as usize + 14], [0; 4]);

    // Non-rectangular clips still honor shader_clipped admission.
    let mut defended_rounded = DrawList::new();
    defended_rounded.push(DrawCmd::PushClip(ClipShape::new(
        Rect::new(2.0, 2.0, 12.0, 12.0),
        Corners::all(4.0),
    )));
    defended_rounded.push_material(Rect::new(0.0, 0.0, 16.0, 16.0), defended_id, &[], 1.0, 4);
    defended_rounded.push(DrawCmd::PopClip);
    assert!(
        renderer
            .prepare(&mut state, &queue, &defended_rounded, TARGET, SURFACE)
            .is_ok()
    );
}
