//! Validation for caller-owned command-buffer submissions.

use std::fmt;

/// Receipt for an accepted [`wgpu::Queue::submit`] call.
///
/// In `wgpu` 31, [`wgpu::Queue::submit`] returns `Option<wgpu::SubmissionIndex>` and always
/// yields `None` on browser WebGPU even when the submission succeeds. Wrapping the optional
/// index lets submission-acknowledgement tokens work uniformly across native and WebGPU hosts.
#[derive(Debug, Clone)]
pub struct SubmissionReceipt {
    index: Option<wgpu::SubmissionIndex>,
}

impl SubmissionReceipt {
    /// Wraps the return value of [`wgpu::Queue::submit`].
    ///
    /// On non-WebGPU backends, `None` means the submission was rejected or the device was lost;
    /// pass `None` only when acknowledging an accepted browser WebGPU submission (for example,
    /// after verifying error scopes with [`submit_checked`]).
    #[must_use]
    pub fn from_submit(index: Option<wgpu::SubmissionIndex>) -> Self {
        Self { index }
    }

    /// Wraps a native [`wgpu::SubmissionIndex`].
    #[must_use]
    pub fn from_index(index: wgpu::SubmissionIndex) -> Self {
        Self { index: Some(index) }
    }

    /// Borrows the native submission index, if the backend provides one.
    #[must_use]
    pub fn index(&self) -> Option<&wgpu::SubmissionIndex> {
        self.index.as_ref()
    }

    /// Unwraps the native submission index, if the backend provides one.
    #[must_use]
    pub fn into_index(self) -> Option<wgpu::SubmissionIndex> {
        self.index
    }
}

impl From<Option<wgpu::SubmissionIndex>> for SubmissionReceipt {
    fn from(index: Option<wgpu::SubmissionIndex>) -> Self {
        Self::from_submit(index)
    }
}

impl From<wgpu::SubmissionIndex> for SubmissionReceipt {
    fn from(index: wgpu::SubmissionIndex) -> Self {
        Self::from_index(index)
    }
}

#[derive(Debug)]
struct SubmissionNotAccepted;

impl fmt::Display for SubmissionNotAccepted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("queue submission was not accepted (device may be lost)")
    }
}

impl std::error::Error for SubmissionNotAccepted {}

/// Submits one encoder and awaits any wgpu errors before acknowledging the work.
/// On error, abort the associated staging, prepass, and readback candidates.
/// For commands recorded under an earlier error scope, check that scope as well.
/// This checks submission acceptance, without waiting for GPU execution.
pub async fn submit_checked(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    encoder: wgpu::CommandEncoder,
) -> Result<SubmissionReceipt, wgpu::Error> {
    let internal = device.push_error_scope(wgpu::ErrorFilter::Internal);
    let memory = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
    let validation = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let index = queue.submit([encoder.finish()]);
    let validation = validation.pop();
    let memory = memory.pop();
    let internal = internal.pop();
    if let Some(error) = memory.await.or(validation.await).or(internal.await) {
        Err(error)
    } else if index.is_none() && device.adapter_info().backend != wgpu::Backend::BrowserWebGpu {
        // On native wgpu-core, DeviceError::Lost bypasses error scopes and returns None.
        Err(wgpu::Error::Internal {
            source: Box::new(SubmissionNotAccepted),
            description: SubmissionNotAccepted.to_string(),
        })
    } else {
        Ok(SubmissionReceipt::from_submit(index))
    }
}
