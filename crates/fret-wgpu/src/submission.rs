//! Validation for caller-owned command-buffer submissions.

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
    } else {
        Ok(SubmissionReceipt::from_submit(index))
    }
}
