use super::*;
use crate::vello_layer::{VelloLayerId, VelloLayerRenderer, vello_gpu};

#[test]
fn oversized_conversion_source_is_not_retained() {
    let (device, _) = wgpu::Device::noop(&Default::default());
    let mut conversion = TargetConversion::default();
    let limit = device.limits().max_texture_dimension_2d;
    let small = backing_size([16, 16], None, limit);
    let warm = conversion.raster_view(&device, small);
    let size = backing_size([4097, 4097], None, limit);
    assert!(texture_bytes(size, RASTER_FORMAT, 1) > conversion.budget);
    let first = conversion.raster_view(&device, size);
    let second = conversion.raster_view(&device, size);
    assert_eq!(first.texture(), second.texture());
    assert_eq!(conversion.raster_allocations, 2);
    assert_eq!(
        conversion.raster_view(&device, small).texture(),
        warm.texture()
    );
    conversion.finish_batch();
    assert_eq!(conversion.raster_bytes, 16 * 16 * 8);
}

#[test]
fn conversion_evicts_the_least_recently_used_bucket() {
    let (device, _) = wgpu::Device::noop(&Default::default());
    let limit = device.limits().max_texture_dimension_2d;
    let [a, b, c] = [[16, 8], [8, 16], [32, 4]].map(|size| backing_size(size, None, limit));
    let mut conversion = TargetConversion {
        budget: 2 * 1024,
        ..TargetConversion::default()
    };
    let first = conversion.raster_view(&device, a);
    let older = conversion.raster_view(&device, b);
    assert_eq!(
        conversion.raster_view(&device, a).texture(),
        first.texture()
    );
    conversion.raster_view(&device, c);
    conversion.finish_batch();
    assert_eq!(conversion.raster.len(), 2);
    assert_eq!(conversion.raster_bytes, 2 * 1024);
    assert_eq!(
        conversion.raster_view(&device, a).texture(),
        first.texture()
    );
    assert_ne!(
        conversion.raster_view(&device, b).texture(),
        older.texture()
    );
}

#[test]
fn conversion_budgets_the_output_mips_and_depth_with_the_raster() {
    let (device, _) = wgpu::Device::noop(&Default::default());
    let limit = device.limits().max_texture_dimension_2d;
    let wide = backing_size([5, 3], None, limit);
    let tall = backing_size([3, 5], None, limit);
    let raster_bytes = 32 * 8;
    let output_bytes = (32 + 8 + 2 + 1) * 8 + 32 * 4;
    let mut conversion = TargetConversion {
        budget: raster_bytes + output_bytes,
        ..TargetConversion::default()
    };
    let older = conversion.raster_view(&device, tall);
    let raster = conversion.raster_view(&device, wide);
    assert_eq!(conversion.raster_bytes, 2 * raster_bytes);
    let target = conversion.layer_target(
        &device,
        wide,
        VelloLayerOptions {
            format: crate::vello_layer::VelloLayerFormat::Rgba16Float,
            depth: true,
            mipmaps: true,
        },
        &raster,
    );
    assert_eq!(
        conversion.live_output_bytes.load(Ordering::Relaxed),
        output_bytes
    );
    conversion.finish_batch();
    assert_eq!(conversion.raster_bytes, raster_bytes);
    assert_eq!(
        conversion.raster_view(&device, wide).texture(),
        raster.texture()
    );
    assert_ne!(
        conversion.raster_view(&device, tall).texture(),
        older.texture()
    );

    let alias = target.clone();
    drop(target);
    assert_eq!(
        conversion.live_output_bytes.load(Ordering::Relaxed),
        output_bytes
    );
    drop(alias);
    assert_eq!(conversion.live_output_bytes.load(Ordering::Relaxed), 0);
}

#[test]
fn repeated_over_budget_resolves_share_one_texture_and_binding_in_an_encoder() {
    let (device, queue) = wgpu::Device::noop(&Default::default());
    let mut conversion = TargetConversion {
        budget: 1,
        ..TargetConversion::default()
    };
    let size = backing_size([16, 16], None, device.limits().max_texture_dimension_2d);
    let source = conversion.raster_view(&device, size);
    let target = conversion.layer_target(&device, size, VelloLayerOptions::default(), &source);
    let mut encoder = device.create_command_encoder(&Default::default());
    for _ in 0..16 {
        assert_eq!(conversion.raster_view(&device, size), source);
        conversion.write(&device, &queue, &mut encoder, &target, [16; 2]);
    }
    assert_eq!(conversion.raster_allocations, 1);
    assert_eq!(conversion.raster[0].bindings.len(), 1);
    conversion.finish_batch();
    assert_eq!(conversion.raster_bytes, 0);
    queue.submit([encoder.finish()]);
}

#[test]
fn conversion_reuses_dirty_layer_buckets_until_reset() {
    let instance = wgpu::Instance::default();
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        eprintln!("Skipping fret-wgpu vello layer test: no GPU adapter");
        return;
    };
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let mut layers = VelloLayerRenderer::new(&device, &queue);
    let bindings = vello_gpu::TextureBindings::new();
    let scenes = [
        vello_gpu::Scene::new(48, 26),
        vello_gpu::Scene::new(26, 48),
        vello_gpu::Scene::new(60, 29),
    ];
    let render = |layers: &mut VelloLayerRenderer, revision, order: [usize; 3]| {
        let mut encoder = device.create_command_encoder(&Default::default());
        let mut prepass = layers.begin_prepass();
        for index in order {
            prepass
                .render(
                    &mut encoder,
                    VelloLayerId(index as u32),
                    revision,
                    &scenes[index],
                    &bindings,
                    VelloLayerOptions {
                        mipmaps: true,
                        ..VelloLayerOptions::default()
                    },
                )
                .unwrap();
        }
        prepass.submitted(&crate::SubmissionReceipt::from_submit(
            queue.submit([encoder.finish()]),
        ));
    };
    render(&mut layers, 1, [0, 1, 2]);
    let raster_views = |conversion: &TargetConversion| {
        conversion
            .raster
            .iter()
            .map(|bucket| (bucket.view.texture().size(), bucket.view.clone()))
            .collect::<FxHashMap<_, _>>()
    };
    let original = raster_views(&layers.conversion);
    let resolve = layers.layers[&VelloLayerId(0)].target.resolve.clone();
    assert!(!resolve.mips.is_empty());
    assert_eq!(original.len(), 2, "wide and tall backing buckets");
    render(&mut layers, 2, [2, 1, 0]);
    assert_eq!(raster_views(&layers.conversion), original);
    assert!(Arc::ptr_eq(
        &layers.layers[&VelloLayerId(0)].target.resolve,
        &resolve
    ));
    drop(resolve);
    assert_eq!(layers.clear().len(), 3);
    assert_eq!(
        layers.conversion.live_output_bytes.load(Ordering::Relaxed),
        0
    );
    assert_eq!(raster_views(&layers.conversion), original);
    assert!(layers.reset_and_shrink().is_empty());
    assert!(layers.conversion.raster.is_empty());
    render(&mut layers, 3, [0, 1, 2]);
    let rebuilt = raster_views(&layers.conversion);
    assert_eq!(rebuilt.len(), original.len());
    assert!(original.iter().all(|(size, view)| rebuilt[size] != *view));
}

#[test]
fn transient_depth_requires_single_use_and_discard() {
    use wgpu::{StoreOp::*, TextureUsages as U};
    for hint in [None, Some(false), Some(true)] {
        for (store, reload) in [
            (Store, true),
            (Discard, true),
            (Store, false),
            (Discard, false),
        ] {
            let usage = super::depth_usage(hint, store, reload);
            assert!(usage.contains(U::RENDER_ATTACHMENT));
            assert_eq!(
                usage.contains(U::TRANSIENT_ATTACHMENT),
                hint == Some(true) && store == Discard && !reload
            );
        }
    }
}
