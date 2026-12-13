use super::*;
use crate::{PassTargetKey, WgpuUiRenderer};
use fret_core::{
    NodeKind, NodeStyle, UiTree,
    paint::{PaintCache, extract_draw_list},
    text::TextLayoutCache,
};
use fret_render::{Color, DrawList, Rect, UiSurface};

#[test]
fn repeated_subtree_mounts_reuse_small_pass_storage_after_a_large_frame() {
    let (adapter, device, queue) = super::super::noop_device();
    let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
    let target = PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm);
    renderer
        .pipelines
        .insert(target, renderer.shaders.pipelines(&device, target));
    let mut pass = renderer.create_pass_state();
    let surface = UiSurface::Offscreen {
        width: 128.0,
        height: 128.0,
        scale_factor: 1.0,
    };
    let mut list = DrawList::new();
    for index in 0..1024 {
        list.push_quad(
            Rect::new(
                (index % 32) as f32 * 4.0,
                (index / 32) as f32 * 4.0,
                4.0,
                4.0,
            ),
            Color::WHITE,
            Default::default(),
            1.0,
            Default::default(),
        );
    }
    let large = renderer
        .prepare(&mut pass, &queue, &list, target, surface)
        .unwrap();
    let oversized = pass.frame_buffers.instances.size();
    assert!(oversized >= large.instance_upload_bytes - size_of::<GpuClip>() as u64);
    let mut tree = UiTree::new();
    let mut text = TextLayoutCache::new();
    let mut paint = PaintCache::new();
    let mut first_small = None;
    let mut trimmed = None;
    for cycle in 0..100 {
        let root = tree.spawn(
            NodeKind::Box,
            NodeStyle::default().with(|style| style.background = Color::WHITE),
        );
        let _ = tree
            .node_mut(root)
            .unwrap()
            .set_bounds(Rect::new(0.0, 0.0, 8.0, 8.0));
        extract_draw_list(&tree, root, &mut text, &mut paint, 1.0, &mut list);
        let updated = renderer
            .prepare(&mut pass, &queue, &list, target, surface)
            .unwrap();
        assert_eq!(updated.draw_calls, 1);
        let small = *first_small.get_or_insert(updated.instance_upload_bytes);
        assert_eq!(updated.instance_upload_bytes, small);
        for _ in 0..6 {
            assert_eq!(
                renderer
                    .prepare(&mut pass, &queue, &list, target, surface)
                    .unwrap()
                    .instance_upload_bytes,
                0
            );
        }
        let capacity = pass.frame_buffers.instances.size();
        if cycle >= 86 {
            assert!(capacity < oversized / 32);
            assert_eq!(capacity, *trimmed.get_or_insert(capacity));
        }
        assert!(tree.remove_subtree(root));
        text.prune_removed(&tree);
        queue.submit([]);
    }
    println!(
        "GPU instance buffer: {oversized} B after spike, {} B after 100 mount/drop cycles",
        trimmed.unwrap()
    );
}
