use fret_render::DrawList;
use fret_wgpu::{ExternalTextureDesc, PassTargetKey, TextureSamplerDesc, WgpuUiRenderer};

use crate::gpu_harness::noop_gpu;

#[path = "../../src/renderer/indexed_paint/fixture.rs"]
mod fixture;
use fixture::{QUAD, SURFACE, TARGET, extract};

#[test]
fn wave3c_double_buffered_draw_lists_reuse_byte_identical_paint() {
    let (adapter, device, queue) = noop_gpu();
    let mut renderer = fixture::setup(&device, &adapter);
    let mut state = renderer.create_pass_state();
    let mut front = DrawList::new();
    let mut back = DrawList::new();
    extract(&mut front, QUAD, [0.25, 0.5], 1);
    extract(&mut back, QUAD, [0.25, 0.5], 1);
    for (list, paint_bytes) in [
        (&front, 176 + 48),
        (&back, 0),
        (&front, 0),
        (&back, 0),
        (&front, 0),
    ] {
        let stats = renderer
            .prepare(&mut state, &queue, list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(stats.instance_upload_bytes, 2 * 64 + paint_bytes);
        queue.submit([]);
    }
    extract(&mut back, QUAD, [0.5, 0.5], 1);
    for (list, paint_bytes) in [(&back, 176), (&front, 0)] {
        let stats = renderer
            .prepare(&mut state, &queue, list, TARGET, SURFACE)
            .unwrap();
        assert_eq!(stats.instance_upload_bytes, 2 * 64 + paint_bytes);
        queue.submit([]);
    }
}
