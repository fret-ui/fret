//! End-to-end stage profiles on real, verified App images.
#![forbid(unsafe_code)]
use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_bench::{
    Gpu, Report,
    fret_support::{FrameOutput, compile_fretb},
    print_reports,
    profile::{
        self, ChromeTraceRecorder, FrameAllocations, FrameTimeline, GpuMetrics, measure_stages,
        profile_with,
    },
    samples, wanted, warmup,
};
use fret_core::{
    InputEvent, NodeId, PointerButton, PointerId, UiTree, input::PointerPhase,
    layout::ViewportMetrics,
};
use fret_data::{
    DataStore, UiValue,
    frame::{SurfaceFrame, SurfaceFrameInput},
    patch::VirtualAdapters,
    runtime::{BundleMountOptions, FretBundle, MountedBundle},
};
use fret_loader::MountProfile;
use serde_json::{Value, json};
use std::time::Instant;

#[path = "../fret/parity.rs"]
mod parity;
#[path = "../fret/stress.rs"]
mod stress;
const SIZE: [u32; 2] = [1280, 800];

use offscreen::{Offscreen, capture_if_requested, check_glyphs};

// The shared offscreen API returns timestamps only. Compile the same fixture here
// so we can count both sides of ring.finish without exposing its private GPU state.
pub mod offscreen {
    include!("../fret/offscreen.rs");

    impl Offscreen {
        pub(super) fn profile_frame(
            &mut self,
            frame: &FrameOutput,
            size: [u32; 2],
            allocations: &mut super::FrameAllocations,
        ) -> (GpuMetrics, Instant, Instant) {
            let (staged, mut encoder, view, depth, queue, device, ring) =
                allocations.wgpu_prepare.measure(|| {
                    self.resize(size);
                    let surface = UiSurface::Offscreen {
                        width: size[0] as f32,
                        height: size[1] as f32,
                        scale_factor: 1.,
                    };
                    let mut target = PassTargetKey::new(FORMAT);
                    if self.depth.is_some() {
                        target = target.with_depth_format(DEPTH);
                    }
                    self.ring.begin_frame().unwrap();
                    let mut encoder = self.device.create_command_encoder(&Default::default());
                    let staged = self
                        .renderer
                        .prepare_with_ring(
                            &mut self.state,
                            &frame.list,
                            target,
                            surface,
                            &frame.text,
                            FrameRingUpload {
                                encoder: &mut encoder,
                                ring: &mut self.ring,
                            },
                        )
                        .unwrap();
                    self.ring.finish(&mut encoder).unwrap();
                    (
                        staged,
                        encoder,
                        &self.view,
                        &self.depth,
                        &self.queue,
                        &self.device,
                        &mut self.ring,
                    )
                });
            let stats = staged.stats();
            let prepared = Instant::now();
            allocations.wgpu_render.measure(|| {
                let submission = staged
                    .submit_with_recording::<RenderError>(|renderer, recording| {
                        {
                            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                                    view,
                                    depth_slice: None,
                                    resolve_target: None,
                                    ops: wgpu::Operations {
                                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                                        store: wgpu::StoreOp::Store,
                                    },
                                })],
                                depth_stencil_attachment: depth.as_ref().map(|(view, _)| {
                                    wgpu::RenderPassDepthStencilAttachment {
                                        view,
                                        depth_ops: Some(wgpu::Operations {
                                            load: wgpu::LoadOp::Clear(1.0),
                                            store: wgpu::StoreOp::Discard,
                                        }),
                                        stencil_ops: None,
                                    }
                                }),
                                ..Default::default()
                            });
                            if let Some((_, pipeline)) = depth {
                                pass.set_pipeline(pipeline);
                                pass.draw(0..3, 0..1);
                            }
                            renderer.render_screen(
                                recording.state(),
                                &mut UiRenderPass::new(&mut pass, size),
                            )?;
                        }
                        Ok(Some(queue.submit([encoder.finish()])))
                    })
                    .unwrap()
                    .expect("offscreen submission");
                device
                    .poll(wgpu::PollType::Wait {
                        submission_index: Some(submission),
                        timeout: None,
                    })
                    .unwrap();
                ring.recall().unwrap();
            });
            (stats.into(), prepared, Instant::now())
        }
    }
}

struct Scene {
    tree: UiTree,
    store: DataStore,
    mount: MountedBundle,
    base: BaseRuntime,
    output: FrameOutput,
    size: [u32; 2],
}
impl Scene {
    fn load(
        bytes: &[u8],
        values: &[(&str, UiValue)],
        actions: &[&str],
        adapters: &VirtualAdapters,
    ) -> Self {
        let bundle = FretBundle::from_fretb(bytes, &MountProfile::default()).unwrap();
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let paths: Vec<_> = values
            .iter()
            .map(|(name, v)| {
                let path = store.path(name);
                assert!(store.set(path, v.clone()));
                path
            })
            .collect();
        let options = BundleMountOptions::default()
            .with_extern_paths(&paths)
            .with_actions(actions)
            .with_virtual_adapters(adapters)
            .with_tags(CONTROL_TAGS)
            .with(|o| o.capture_properties = true);
        let mount = bundle
            .mount("Main", &mut tree, &mut store, options)
            .expect("mount verified profile image");
        let mut base = BaseRuntime::default();
        base.attach_bundle(&mut tree, &mut store, &mount).unwrap();
        Self {
            tree,
            store,
            mount,
            base,
            output: FrameOutput::default(),
            size: SIZE,
        }
    }
    fn node(&self, key: &str) -> NodeId {
        self.tree
            .find_by_key(self.mount.root(), key)
            .unwrap_or_else(|| panic!("missing {key}"))
    }
    fn center(&self, id: NodeId) -> [f32; 2] {
        let b = self.tree.visual_bounds(id).unwrap();
        [b.x + b.width * 0.5, b.y + b.height * 0.5]
    }
    fn dispatch(&mut self, event: InputEvent) {
        let _ = self.base.dispatch(
            &mut self.tree,
            &mut self.store,
            self.mount.root(),
            event,
            Default::default(),
        );
    }
    fn click(&mut self, point: [f32; 2]) {
        for phase in [
            PointerPhase::Down(PointerButton::Primary),
            PointerPhase::Up(PointerButton::Primary),
        ] {
            self.dispatch(phase.at(PointerId::Mouse, point));
        }
    }
    fn flush(&mut self) {
        self.base
            .flush_bundle(&mut self.tree, &mut self.store, &mut self.mount)
            .unwrap();
    }
    fn layout(&mut self) {
        let input = SurfaceFrameInput::new(
            self.mount.root(),
            ViewportMetrics::new(self.size.map(|v| v as f32)),
            1.,
            0.,
        );
        let mut frame = SurfaceFrame {
            tree: &mut self.tree,
            store: &mut self.store,
            text: &mut self.output.text,
            paint_cache: &mut self.output.paint,
            draw_list: &mut self.output.list,
        };
        // Use the production pass limit and the same layout gate after every geometry sync.
        frame
            .settle_layout_with_feedback(
                input,
                &mut self.base,
                |base, input, tree, text| {
                    input.layout(tree, text);
                    base.sync_layout_with_text(tree, text);
                },
                |_, frame, allow| {
                    let pending = input.needs_layout(frame.tree, frame.text);
                    assert!(!pending || allow, "controller geometry did not settle");
                    Ok::<_, std::convert::Infallible>(pending)
                },
            )
            .unwrap();
    }
    fn settle(&mut self) {
        self.flush();
        self.layout();
        self.output.paint(&mut self.tree, self.mount.root());
    }
    fn visible_box(&self, id: NodeId) -> fret_render::Rect {
        let b = self.tree.paint_bounds(id).expect("projected bounds");
        assert!(
            b.width > 0.
                && b.height > 0.
                && b.x >= 0.
                && b.y >= 0.
                && b.x + b.width <= self.size[0] as f32 + 0.01
                && b.y + b.height <= self.size[1] as f32 + 0.01,
            "{id:?} bounds {b:?} outside {:?}",
            self.size
        );
        b
    }
    fn details(&self, gpu: &Offscreen) -> Value {
        json!({"render_target":gpu.receipt(),"size_px":self.size,"retained_nodes":self.tree.len()})
    }
    fn frame(
        &mut self,
        gpu: &mut Offscreen,
        work: &mut impl Work,
        i: usize,
        stages: &mut FrameAllocations,
    ) -> (GpuMetrics, FrameTimeline) {
        let start = Instant::now();
        stages.input.measure(|| work.input(self, i));
        let input = Instant::now();
        stages.controls.measure(|| work.controls(self, i));
        let controls = Instant::now();
        stages.vm_flush.measure(|| {
            work.publish(self);
            self.flush();
        });
        let flushed = Instant::now();
        stages.layout_text.measure(|| self.layout());
        let laid_out = Instant::now();
        stages
            .paint_extract
            .measure(|| self.output.paint(&mut self.tree, self.mount.root()));
        let painted = Instant::now();
        let resize = Instant::now();
        let (metrics, prepared, completed) = gpu.profile_frame(&self.output, self.size, stages);
        let timeline = FrameTimeline {
            setup: None,
            input: start..input,
            controls: input..controls,
            vm_flush: controls..flushed,
            layout_text: flushed..laid_out,
            paint_extract: laid_out..painted,
            wgpu_prepare: resize..prepared,
            wgpu_render: prepared..completed,
        };
        (metrics, timeline)
    }
}
trait Work {
    fn direction(&self, _i: usize) -> Option<&'static str> {
        None
    }
    fn input(&mut self, _scene: &mut Scene, _i: usize) {}
    fn controls(&mut self, _scene: &mut Scene, _i: usize) {}
    fn publish(&mut self, _scene: &mut Scene) {}
    fn check(&mut self, _scene: &mut Scene, _i: usize) {}
}
impl Work for () {}
fn run(
    id: &'static str,
    trace: &mut ChromeTraceRecorder,
    scene: &mut Scene,
    gpu: &mut Offscreen,
    work: &mut impl Work,
    hz: Option<u32>,
) -> Report {
    let report = profile_with(id, warmup(), samples(), hz, trace, |i| {
        let measured = measure_stages(work.direction(i), |stages| {
            scene.frame(gpu, work, i, stages)
        });
        work.check(scene, i);
        measured
    });
    check_glyphs(&scene.output.list);
    assert!(report.profile().unwrap().gpu_metrics.glyph_instances > 0);
    capture_if_requested(gpu, &id.replace('.', "-"));
    report
}
fn main() {
    let mut trace = ChromeTraceRecorder::from_env();
    let mut reports = Vec::new();
    parity::run_all(&mut reports, &mut trace);
    stress::run_all(&mut reports, &mut trace);
    assert!(!reports.is_empty(), "unknown FRET_BENCH_WORKLOAD");
    trace.write().expect("write Chrome trace");
    print_reports("profile-bench", &reports);
}
