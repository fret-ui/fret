//! Native pipeline compilation. Only the caller publishes validated pipelines.

use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{OnceLock, mpsc},
    thread,
};

use super::super::{Observer, RenderError, registry::poll_validation};
use super::{BuiltinPipeline, StartupObserver};

type Job = Box<dyn FnOnce() + Send>;
type Slot<'a> = (&'a OnceLock<wgpu::RenderPipeline>, BuiltinPipeline);

fn start_worker(index: usize) -> Option<mpsc::Sender<Job>> {
    let (sender, receiver) = mpsc::channel::<Job>();
    thread::Builder::new()
        .name(format!("fret-pipeline-{index}"))
        .spawn(move || {
            for job in receiver {
                job();
            }
        })
        .ok()?;
    Some(sender)
}

pub(super) fn worker(index: usize) -> Option<&'static mpsc::Sender<Job>> {
    // wgpu retains error scopes by thread ID for the lifetime of each device.
    static WORKERS: [OnceLock<Option<mpsc::Sender<Job>>>; 2] = [const { OnceLock::new() }; 2];
    WORKERS[index].get_or_init(|| start_worker(index)).as_ref()
}

fn checked_build(
    pipeline: &BuiltinPipeline,
    device: &wgpu::Device,
    cache: Option<&wgpu::PipelineCache>,
    observer: Observer<'_>,
) -> Option<wgpu::RenderPipeline> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let result = pipeline.spec().build(device, cache, observer);
    let errors = [validation.pop(), memory.pop(), internal.pop()];
    errors
        .into_iter()
        .all(|error| matches!(poll_validation(error), std::task::Poll::Ready(None)))
        .then_some(result)
}

pub(super) fn compile<'a>(
    jobs: &[Slot<'_>],
    device: &wgpu::Device,
    cache: Option<&wgpu::PipelineCache>,
    startup: Option<StartupObserver<'_>>,
    get_worker: impl Fn(usize) -> Option<&'a mpsc::Sender<Job>>,
) -> Result<(), RenderError> {
    let observer = startup.map(StartupObserver::get);
    let count = if jobs.len() >= 4 { 2 } else { 1 };
    if jobs.len() > 1
        && !matches!(startup, Some(StartupObserver::Borrowed(_)))
        && let Some(workers) = (0..count).map(get_worker).collect::<Option<Vec<_>>>()
    {
        let (send, results) = mpsc::channel();
        for (index, (_, pipeline)) in jobs.iter().enumerate().skip(1) {
            let device = device.clone();
            let cache = cache.cloned();
            let pipeline = pipeline.clone();
            let trace = match startup {
                Some(StartupObserver::Shared(trace)) => Some(trace.clone()),
                _ => None,
            };
            let reply = send.clone();
            let job = move || {
                let result = catch_unwind(AssertUnwindSafe(|| {
                    checked_build(&pipeline, &device, cache.as_ref(), trace.as_deref())
                }));
                let _ = reply.send((index, result));
            };
            // Disconnected workers leave their slots empty for the serial pass.
            let _ = workers[(index - 1) % count].send(Box::new(job));
        }
        drop(send);
        let heaviest = catch_unwind(AssertUnwindSafe(|| {
            checked_build(&jobs[0].1, device, cache, observer)
        }));
        // Finish every outstanding callback before propagating a panic to the caller.
        let mut panic = None;
        for (index, result) in std::iter::once((0, heaviest)).chain(results) {
            match result {
                Ok(Some(pipeline)) => {
                    let _ = jobs[index].0.set(pipeline);
                }
                Ok(None) => {}
                Err(payload) => {
                    panic.get_or_insert(payload);
                }
            }
        }
        if let Some(payload) = panic {
            resume_unwind(payload);
        }
    }
    for (slot, pipeline) in jobs {
        if slot.get().is_some() {
            continue;
        }
        let Some(valid) = checked_build(pipeline, device, cache, observer) else {
            // Only wgpu can deliver an error to the caller's outer scope or uncaptured
            // handler. Replay without our scopes and never publish the unchecked handle.
            drop(pipeline.spec().build(device, cache, observer));
            return Err(RenderError::PipelineCreation(pipeline.label));
        };
        let _ = slot.set(valid);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::renderer::{PassTargetKey, WgpuUiRenderer, noop_device};

    fn fixture() -> (wgpu::Device, BuiltinPipeline) {
        let (adapter, device, _) = noop_device();
        let renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let (module, layout) = renderer.shaders.shader(&renderer, 0, None);
        (
            device,
            BuiltinPipeline {
                label: crate::debug_labels::PIPELINE_SIMPLE_QUAD,
                layout: layout.clone(),
                module: module.clone(),
                target: PassTargetKey::new(wgpu::TextureFormat::Rgba8Unorm),
                fragment_entry: "fs_simple",
            },
        )
    }

    #[test]
    fn failed_spawn_compiles_all_slots_on_the_caller() {
        let (device, pipeline) = fixture();
        let slots = [OnceLock::new(), OnceLock::new()];
        let jobs = [(&slots[0], pipeline.clone()), (&slots[1], pipeline)];
        let attempted = std::cell::Cell::new(false);
        compile(&jobs, &device, None, None, |_| {
            attempted.set(true);
            None
        })
        .unwrap();
        assert!(attempted.get());
        assert!(slots.iter().all(|slot| slot.get().is_some()));
    }

    #[test]
    fn rejected_worker_pipeline_reaches_outer_scope_and_leaves_slot_retryable() {
        let (device, pipeline) = fixture();
        let good = OnceLock::new();
        let rejected = OnceLock::new();
        let mut invalid = pipeline.clone();
        invalid.fragment_entry = "missing_fragment";
        let jobs = [(&good, pipeline.clone()), (&rejected, invalid)];
        let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
        assert!(matches!(
            compile(&jobs, &device, None, None, worker),
            Err(RenderError::PipelineCreation(_))
        ));
        let error = pollster::block_on(scope.pop()).expect("caller validation scope");
        assert!(error.to_string().contains("missing_fragment"), "{error}");
        assert!(good.get().is_some());
        assert!(rejected.get().is_none());
        compile(&[(&rejected, pipeline)], &device, None, None, worker).unwrap();
        assert!(rejected.get().is_some());
    }
}
