use std::sync::Arc;

use super::{
    DeviceErrorState, GpuErrorScopes, HostError, gpu_error, validate_scopes, validate_submission,
};

#[test]
fn a_lost_device_does_not_wait_for_validation_or_present() {
    let errors = Arc::new(DeviceErrorState::default());
    errors.report_loss(wgpu::DeviceLostReason::Unknown, "lost before waiting");
    assert!(!validate_submission(&errors, || panic!("must not wait on a lost device")).unwrap());
}

#[test]
fn loss_during_validation_defers_presentation_to_recovery() {
    let errors = Arc::new(DeviceErrorState::default());
    assert!(
        !validate_submission(&errors, || {
            errors.report_loss(wgpu::DeviceLostReason::Unknown, "lost while waiting");
            Some(gpu_error("rejected submission from the lost device"))
        })
        .unwrap()
    );
}

#[test]
fn a_live_devices_validation_error_still_fails_the_frame() {
    let errors = DeviceErrorState::default();
    assert!(matches!(
        validate_submission(&errors, || Some(gpu_error("invalid command"))),
        Err(HostError::Gpu(error)) if error == "invalid command"
    ));
    assert!(validate_submission(&errors, || None).unwrap());
}

#[test]
fn dropping_a_lost_window_frame_settles_gpu_error_scopes_in_order() {
    use crate::session::native_backend_tests::gpu_pool::{isolated_gpu_with, noop_descriptor};

    let gpu = isolated_gpu_with(noop_descriptor(), |_| Default::default()).expect("NOOP adapter");
    let device = gpu.device;
    let scopes = GpuErrorScopes::new(&device);
    let errors = Arc::new(DeviceErrorState::default());
    errors.report_loss(wgpu::DeviceLostReason::Unknown, "window frame lost");
    assert!(!validate_scopes(&errors, scopes).unwrap());
    assert!(GpuErrorScopes::new(&device).resolve().is_none());
}
