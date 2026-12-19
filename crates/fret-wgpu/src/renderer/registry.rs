//! Revision-tracked registrations for textures, samplers, and custom materials.

use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError},
    task::{Context, Poll, Waker},
};

use fret_render::{
    ColorTransfer, MaterialAdmissionError, MaterialAdmissionPolicy, MaterialAdmissionReceipt,
    MaterialId, MaterialShaderDigest, MaterialShaderReflection, ShaderFeatureFlags,
    ShaderModuleSource, TextureId, admit_material_wesl, custom_material_wgsl_source,
};
use rustc_hash::FxHashMap;
use wgpu::{ErrorFilter, TextureDimension, TextureFormat, TextureUsages};

use super::resources::{ImageSampler, TextureBinding};
use super::{
    ExternalTextureDesc, Material, MaterialDesc, PassTargetKey, RenderError, TextureSlot,
    WgpuUiRenderer,
};

#[derive(Debug, Default)]
#[cfg_attr(feature = "vello", derive(Clone))]
pub(super) struct TextureRegistry {
    #[cfg(not(feature = "vello"))]
    entries: TextureEntries,
    // The legacy Vello callback can move the renderer. Keep its rollback destination stable.
    #[cfg(feature = "vello")]
    entries: Arc<Mutex<TextureEntries>>,
}

#[derive(Debug, Default)]
pub(super) struct TextureEntries {
    pub slots: FxHashMap<TextureId, Arc<TextureSlot>>,
    #[cfg(feature = "vello")]
    pub ring_ids: rustc_hash::FxHashSet<TextureId>,
    // Keep registration metadata in the renderer's existing resource registry storage.
    material_registrations: FxHashMap<MaterialId, MaterialRegistration>,
}

#[derive(Debug, Default)]
struct MaterialRegistration {
    generation: u64,
    targets: FxHashMap<PassTargetKey, MaterialTargetRegistration>,
}

#[derive(Debug, Clone, Copy)]
struct MaterialTargetRegistration {
    generation: u64,
    digest: Option<MaterialShaderDigest>,
}

impl TextureRegistry {
    pub(super) fn get(&self, id: &TextureId) -> Option<Arc<TextureSlot>> {
        self.read(|entries| entries.slots.get(id).cloned())
    }

    pub(super) fn read<T>(&self, read: impl FnOnce(&TextureEntries) -> T) -> T {
        #[cfg(not(feature = "vello"))]
        return read(&self.entries);
        #[cfg(feature = "vello")]
        read(&self.entries.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub(super) fn edit<T>(&mut self, edit: impl FnOnce(&mut TextureEntries) -> T) -> T {
        #[cfg(not(feature = "vello"))]
        return edit(&mut self.entries);
        #[cfg(feature = "vello")]
        edit(&mut self.entries.lock().unwrap_or_else(PoisonError::into_inner))
    }

    #[cfg(feature = "vello")]
    pub(super) fn same_owner(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.entries, &other.entries)
    }
}

/// A viewport registration scoped to a single renderer and producer lifetime.
/// Resolve it immediately before emitting a draw or processing a queued update.
/// Clones retain only the identity, never the device or texture lease.
#[derive(Debug, Clone)]
pub struct ExternalTextureHandle {
    renderer_id: Arc<()>,
    id: TextureId,
    registration: u64,
}

impl ExternalTextureHandle {
    fn matches(&self, renderer_id: &Arc<()>, registration: Option<u64>) -> bool {
        Arc::ptr_eq(&self.renderer_id, renderer_id) && registration == Some(self.registration)
    }

    /// Resolves the current draw ID, rejecting stale and foreign registrations.
    pub fn resolve(&self, renderer: &WgpuUiRenderer) -> Result<TextureId, RenderError> {
        let registration = renderer
            .textures
            .get(&self.id)
            .and_then(|slot| slot.registration);
        if self.matches(&renderer.id, registration) {
            Ok(self.id)
        } else {
            Err(RenderError::StaleExternalTexture(self.id))
        }
    }

    /// Replaces this viewport's view while retaining its registration.
    pub fn update(
        &self,
        renderer: &mut WgpuUiRenderer,
        desc: ExternalTextureDesc,
    ) -> Result<(), RenderError> {
        immediate_texture_validation(self.update_async(renderer, desc))
    }

    /// Asynchronous replacement for browser WebGPU.
    pub async fn update_async(
        &self,
        renderer: &mut WgpuUiRenderer,
        desc: ExternalTextureDesc,
    ) -> Result<(), RenderError> {
        let id = self.resolve(renderer)?;
        renderer
            .install_texture(id, desc, Some(self.registration))
            .await
    }

    /// Marks an in-place producer write if the viewport still owns its ID.
    pub fn mark_updated(&self, renderer: &WgpuUiRenderer) -> bool {
        self.resolve(renderer)
            .is_ok_and(|id| renderer.mark_texture_updated(id))
    }

    /// Removes this registration only while the viewport owns it.
    #[must_use]
    pub fn unregister(&self, renderer: &mut WgpuUiRenderer) -> bool {
        self.resolve(renderer)
            .is_ok_and(|id| renderer.unregister_external_texture(id))
    }
}

impl WgpuUiRenderer {
    /// Starts a new viewport lifetime. A successful registration retires any
    /// previous handle for this ID, even with identical sampling parameters.
    pub fn register_external_texture_handle(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<ExternalTextureHandle, RenderError> {
        immediate_texture_validation(self.register_external_texture_handle_async(id, desc))
    }

    /// Asynchronous viewport registration for browser WebGPU.
    pub async fn register_external_texture_handle_async(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<ExternalTextureHandle, RenderError> {
        let registration = self.next_registration();
        self.install_texture(id, desc, Some(registration)).await?;
        Ok(ExternalTextureHandle {
            renderer_id: Arc::clone(&self.id),
            id,
            registration,
        })
    }

    /// Registers or replaces a filterable 2D view for a viewport or sprite atlas.
    /// Supply resources created on this renderer's device and wgpu instance.
    /// A rejected replacement preserves the published binding and lease. On browser WebGPU,
    /// use [`Self::register_external_texture_async`] to wait for validation.
    pub fn register_external_texture(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<(), RenderError> {
        immediate_texture_validation(self.register_external_texture_async(id, desc))
    }

    /// Registers a view after awaiting wgpu validation, including on browser WebGPU.
    pub async fn register_external_texture_async(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<(), RenderError> {
        self.install_texture(id, desc, None).await
    }

    async fn install_texture(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
        registration: Option<u64>,
    ) -> Result<(), RenderError> {
        self.check_texture_mutation(id)?;
        let (flags, binding) = self.validate_external_texture(id, desc).await?;
        if let Some(slot) = self
            .textures
            .get(&id)
            .filter(|slot| slot.flags == flags && slot.registration == registration)
        {
            slot.replace_binding(binding)
                .map_err(|()| RenderError::PendingTextureMutation(id))?;
        } else {
            let geometry_revision = self.next_registration();
            self.textures.edit(|entries| {
                entries.slots.insert(
                    id,
                    Arc::new(TextureSlot::new(
                        geometry_revision,
                        flags,
                        binding,
                        registration,
                    )),
                )
            });
        }
        Ok(())
    }

    pub(super) async fn validate_external_texture(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<(u32, TextureBinding), RenderError> {
        if desc
            .renderer_id
            .as_ref()
            .is_some_and(|owner| !Arc::ptr_eq(owner, &self.id))
        {
            return Err(RenderError::StaleExternalTexture(id));
        }
        let texture = desc.texture();
        check_texture_properties(
            texture.dimension(),
            texture.sample_count(),
            texture.usage(),
            desc.view_format(),
            desc.transfer,
        )
        .map_err(|reason| RenderError::InvalidExternalTexture { id, reason })?;

        // The backing texture and deferred descriptor identify the intended view. Keep both
        // creation and binding within the scopes so either can fail before publication.
        let memory = self.device.push_error_scope(ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(ErrorFilter::Internal);
        let validation = self.device.push_error_scope(ErrorFilter::Validation);
        let sampler_desc = desc
            .sampler
            .normalized(self.capabilities.anisotropic_filtering);
        let sampler = self
            .samplers
            .get(&sampler_desc)
            .cloned()
            .unwrap_or_else(|| ImageSampler::new(&self.device, sampler_desc));
        let group = sampler.bind(&self.device, &self.images_layout, &desc.resolve_view());
        // Pop every scope before yielding. A pending validation must leave the caller's
        // error stack intact even when the future is canceled.
        let validation = validation.pop();
        let internal = internal.pop();
        let memory = memory.pop();
        if let Some(error) = validation.await.or(internal.await).or(memory.await) {
            return Err(RenderError::ExternalTextureBinding { id, error });
        }
        self.samplers.entry(sampler_desc).or_insert(sampler);
        Ok((
            desc.sample_flags(),
            TextureBinding {
                group,
                owner: desc.owner,
                #[cfg(feature = "vello")]
                producer_revision: desc.producer_revision,
                #[cfg(feature = "vello")]
                replaced_producer_write: desc.replaced_producer_write,
            },
        ))
    }

    /// Replaces a registered view. A view or sampler update reaches prepared states that share
    /// the current registration. Changing transfer or alpha starts a new binding for future
    /// prepares because those modes are part of the instance data. Returns `Ok(false)` if the
    /// texture is absent. On browser WebGPU, use [`Self::update_external_texture_async`].
    pub fn update_external_texture(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<bool, RenderError> {
        immediate_texture_validation(self.update_external_texture_async(id, desc))
    }

    /// Replaces a registered view after awaiting wgpu validation, including on browser WebGPU.
    pub async fn update_external_texture_async(
        &mut self,
        id: TextureId,
        desc: ExternalTextureDesc,
    ) -> Result<bool, RenderError> {
        self.check_texture_mutation(id)?;
        let Some(slot) = self.textures.get(&id) else {
            return Ok(false);
        };
        self.install_texture(id, desc, slot.registration).await?;
        Ok(true)
    }

    /// Signals an in-place texture write so the next prepare can refresh cached composites.
    /// The registration, view and prepared instances keep their current bindings.
    pub fn mark_texture_updated(&self, id: TextureId) -> bool {
        if self.check_texture_mutation(id).is_err() {
            return false;
        }
        self.textures
            .get(&id)
            .is_some_and(|slot| slot.mark_updated())
    }

    /// Removes the registry entry. Previously prepared states may still draw it.
    /// Returns false when the ID is absent or owned by a staged producer transaction.
    #[must_use]
    pub fn unregister_external_texture(&mut self, id: TextureId) -> bool {
        self.check_texture_mutation(id).is_ok()
            && self
                .textures
                .edit(|entries| entries.slots.remove(&id))
                .is_some()
    }

    pub(super) fn check_texture_mutation(&self, id: TextureId) -> Result<(), RenderError> {
        #[cfg(feature = "vello")]
        if self.textures.read(|entries| entries.ring_ids.contains(&id)) {
            return Err(RenderError::PendingTextureMutation(id));
        }
        let _ = id;
        Ok(())
    }

    /// Returns the number of texture IDs in this renderer's registry.
    pub fn external_texture_count(&self) -> usize {
        self.textures.read(|entries| entries.slots.len())
    }

    /// Returns Fret's group 0 layout for globals, instances, and clip chains.
    /// [`fret_render::QUAD_SHADER_PRELUDE`] provides the WGSL ABI.
    pub fn material_layout(&self) -> &wgpu::BindGroupLayout {
        &self.frame_layout
    }

    /// Looks up the stable ID assigned to a material name by this renderer.
    pub fn material_id(&self, name: &str) -> Option<MaterialId> {
        self.material_names.get(name).copied()
    }

    /// Returns the digest of the currently admitted source for this material and target.
    /// Caller-created pipelines registered with [Self::register_material] have no source digest.
    pub fn last_known_good_digest(
        &self,
        id: MaterialId,
        target: PassTargetKey,
    ) -> Option<MaterialShaderDigest> {
        self.material_target_registration(id, target)?.digest
    }

    /// Returns the latest successful pipeline installation generation for this material ID.
    /// Generations start at one and advance across installations for all of the ID's targets.
    pub fn material_generation(&self, id: MaterialId) -> Option<u64> {
        self.textures.read(|entries| {
            entries
                .material_registrations
                .get(&id)
                .map(|registration| registration.generation)
        })
    }

    fn material_target_registration(
        &self,
        id: MaterialId,
        target: PassTargetKey,
    ) -> Option<MaterialTargetRegistration> {
        self.textures.read(|entries| {
            entries
                .material_registrations
                .get(&id)?
                .targets
                .get(&target)
                .copied()
        })
    }

    fn previous_material_generation(&self, name: &str, target: PassTargetKey) -> Option<u64> {
        self.material_target_registration(self.material_id(name)?, target)
            .map(|registration| registration.generation)
    }

    /// Validates and installs a WGSL quad material when the device validates synchronously.
    /// Use [Self::admit_custom_material_wgsl_async] on browser WebGPU.
    /// A rejected update preserves the pipeline, generation, and prepared draws for the target.
    pub fn admit_custom_material_wgsl(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_material_wgsl_async",
            self.admit_custom_material_wgsl_async(
                name,
                target,
                source,
                extra_bind_group_layouts,
                policy,
            ),
        )
    }

    /// Admits authored WGSL and awaits device validation before publishing the pipeline.
    /// The shader uses `vs_main` and `fs_main`, the Fret material ABI, a triangle strip, and
    /// premultiplied output. Supply layouts from this renderer's device for groups one
    /// through three in order. Use [Self::set_material_bind_group] to set their bindings.
    pub async fn admit_custom_material_wgsl_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        self.admit_custom_material_wgsl_checked_async(
            name,
            target,
            source,
            extra_bind_group_layouts,
            policy,
            |_| Ok(()),
        )
        .await
    }

    /// Validates and installs a WGSL quad material synchronously, invoking `check_layout`
    /// against the reflected shader before GPU compilation or pipeline publication.
    /// Use [Self::admit_custom_material_wgsl_checked_async] on browser WebGPU.
    /// A rejected update preserves the pipeline, digest, generation, and prepared draws.
    pub fn admit_custom_material_wgsl_checked(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_material_wgsl_checked_async",
            self.admit_custom_material_wgsl_checked_async(
                name,
                target,
                source,
                extra_bind_group_layouts,
                policy,
                check_layout,
            ),
        )
    }

    /// Admits authored WGSL, invokes `check_layout` against the reflected shader before GPU
    /// compilation, and awaits device validation before publishing the pipeline.
    /// A layout or compilation failure preserves the last-known-good pipeline and generation.
    pub async fn admit_custom_material_wgsl_checked_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        let composed = custom_material_wgsl_source(source, "vs_main", "fs_main", policy)
            .map_err(|error| MaterialAdmissionReceipt::rejected(name, retained, None, error))?;
        self.admit_composed_material_async(
            (name, target, retained),
            composed,
            extra_bind_group_layouts,
            policy,
            check_layout,
        )
        .await
    }

    /// Links, validates, and installs a WESL quad material when the device validates synchronously.
    /// Use [Self::admit_custom_material_wesl_async] on browser WebGPU.
    /// A rejected update preserves the pipeline, generation, and prepared draws for the target.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_custom_material_wesl(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_material_wesl_async",
            self.admit_custom_material_wesl_async(
                name,
                target,
                modules,
                entry_module,
                features,
                extra_bind_group_layouts,
                policy,
            ),
        )
    }

    /// Links and admits authored WESL modules and awaits device validation before publishing the
    /// pipeline. Modules import `fret::prelude` without re-declaring group zero bindings.
    #[allow(clippy::too_many_arguments)]
    pub async fn admit_custom_material_wesl_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        self.admit_custom_material_wesl_checked_async(
            name,
            target,
            modules,
            entry_module,
            features,
            extra_bind_group_layouts,
            policy,
            |_| Ok(()),
        )
        .await
    }

    /// Links, validates, and installs a WESL quad material synchronously, invoking `check_layout`
    /// against the reflected shader before GPU compilation or pipeline publication.
    /// Use [Self::admit_custom_material_wesl_checked_async] on browser WebGPU.
    /// A rejected update preserves the pipeline, digest, generation, and prepared draws.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_custom_material_wesl_checked(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_material_wesl_checked_async",
            self.admit_custom_material_wesl_checked_async(
                name,
                target,
                modules,
                entry_module,
                features,
                extra_bind_group_layouts,
                policy,
                check_layout,
            ),
        )
    }

    /// Links and admits authored WESL modules, invokes `check_layout` against the reflected shader
    /// before GPU compilation, and awaits device validation before publishing the pipeline.
    /// A layout or compilation failure preserves the last-known-good pipeline and generation.
    #[allow(clippy::too_many_arguments)]
    pub async fn admit_custom_material_wesl_checked_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        let composed = admit_material_wesl(
            modules,
            entry_module,
            features,
            "vs_main",
            "fs_main",
            policy,
        )
        .map_err(|error| MaterialAdmissionReceipt::rejected(name, retained, None, error))?;
        self.admit_composed_material_async(
            (name, target, retained),
            composed,
            extra_bind_group_layouts,
            policy,
            check_layout,
        )
        .await
    }

    async fn admit_composed_material_async(
        &mut self,
        (name, target, retained): (&str, PassTargetKey, Option<u64>),
        (source, reflection): (String, MaterialShaderReflection),
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let reject =
            |error| MaterialAdmissionReceipt::rejected(name, retained, Some(&reflection), error);
        let supplied = u32::try_from(extra_bind_group_layouts.len()).unwrap_or(u32::MAX);
        if supplied > policy.max_extra_bind_groups() {
            return Err(reject(MaterialAdmissionError::BindGroupOutOfRange {
                group: supplied,
                max_group: policy.max_extra_bind_groups(),
            }));
        }
        let required = reflection.extra_bind_group_count();
        if required > supplied {
            return Err(reject(MaterialAdmissionError::LayoutMismatch {
                expected_digest: *reflection.digest().as_bytes(),
                detail: format!(
                    "shader requires group {required} and {supplied} extra layouts were supplied"
                ),
            }));
        }
        if let Err(detail) = check_layout(&reflection) {
            return Err(reject(MaterialAdmissionError::LayoutMismatch {
                expected_digest: *reflection.digest().as_bytes(),
                detail,
            }));
        }
        self.validate_target(target).map_err(|error| {
            reject(MaterialAdmissionError::CompilationFailed(error.to_string()))
        })?;
        if self.registration_serial == u64::MAX
            || (self.next_material_id == u32::MAX && self.material_id(name).is_none())
        {
            return Err(reject(MaterialAdmissionError::CompilationFailed(
                "material registration capacity exhausted".into(),
            )));
        }

        let mut extra_layouts = [None; 3];
        for (slot, layout) in extra_layouts.iter_mut().zip(extra_bind_group_layouts) {
            *slot = Some(*layout);
        }
        let pipeline = self
            .compile_material_pipeline(target, source, &reflection, extra_bind_group_layouts)
            .await
            .map_err(reject)?;
        let desc = MaterialDesc::new(target, pipeline)
            .with_shader_clipping(reflection.uses_fret_clip_coverage())
            .with_batching(true)
            .with_extra_layouts(extra_layouts);
        let (id, generation) = self.install_material(name, desc, Some(reflection.digest()));
        Ok((
            id,
            MaterialAdmissionReceipt::accepted(name, generation, &reflection),
        ))
    }

    async fn compile_material_pipeline(
        &self,
        target: PassTargetKey,
        source: String,
        reflection: &MaterialShaderReflection,
        extra_layouts: &[&wgpu::BindGroupLayout],
    ) -> Result<wgpu::RenderPipeline, MaterialAdmissionError> {
        let device = &self.device;
        let memory = device.push_error_scope(ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(ErrorFilter::Internal);
        let validation = device.push_error_scope(ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fret.wgpu.material.shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let mut layouts = [Some(self.material_layout()), None, None, None];
        for (slot, layout) in layouts[1..].iter_mut().zip(extra_layouts) {
            *slot = Some(*layout);
        }
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fret.wgpu.material.pipeline_layout"),
            bind_group_layouts: &layouts[..=extra_layouts.len()],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fret.wgpu.material.pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(reflection.vertex_entry()),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                cull_mode: target.cull_mode(),
                ..Default::default()
            },
            depth_stencil: target.depth_stencil(),
            multisample: wgpu::MultisampleState {
                count: target.sample_count(),
                ..Default::default()
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some(reflection.fragment_entry()),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: target.color_format(),
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        // Pop each scope before awaiting so cancellation leaves the device's stack intact.
        let validation = validation.pop();
        let internal = internal.pop();
        let memory = memory.pop();
        if let Some(error) = validation.await.or(internal.await).or(memory.await) {
            return Err(MaterialAdmissionError::CompilationFailed(error.to_string()));
        }
        Ok(pipeline)
    }

    /// Registers a custom pipeline for a name such as `@pkg/name` and one pass target.
    /// The same name returns the same ID across targets and pipeline replacements.
    /// ID zero is reserved for pending materials and is never returned.
    pub fn register_material(&mut self, name: &str, desc: MaterialDesc<'_>) -> MaterialId {
        self.install_material(name, desc, None).0
    }

    fn install_material(
        &mut self,
        name: &str,
        desc: MaterialDesc<'_>,
        digest: Option<MaterialShaderDigest>,
    ) -> (MaterialId, u64) {
        let MaterialDesc {
            target,
            pipeline,
            shader_clipped,
            batchable,
            extra_layouts,
        } = desc;
        let id = if let Some(&id) = self.material_names.get(name) {
            id
        } else {
            let id = MaterialId(self.next_material_id);
            self.next_material_id = self
                .next_material_id
                .checked_add(1)
                .expect("material IDs exhausted");
            self.material_names.insert(name.into(), id);
            id
        };
        let key = (id, target);
        let extra_layouts = extra_layouts.map(|layout| layout.cloned());
        let mut extra_groups = [None, None, None];
        if let Some(material) = self.materials.get(&key) {
            let old = material
                .extra_groups
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for index in 0..extra_groups.len() {
                if extra_layouts[index] == material.extra_layouts[index] {
                    extra_groups[index] = old[index].clone();
                }
            }
        }
        let revision = self.next_registration();
        self.materials.insert(
            key,
            Arc::new(Material {
                revision,
                pipeline,
                shader_clipped,
                enforce_rect_scissor: digest.is_some(),
                batchable,
                extra_layouts,
                extra_groups: Mutex::new(extra_groups),
            }),
        );
        let generation = self.textures.edit(|entries| {
            let registration = entries.material_registrations.entry(id).or_default();
            registration.generation += 1;
            let generation = registration.generation;
            registration
                .targets
                .insert(target, MaterialTargetRegistration { generation, digest });
            generation
        });
        (id, generation)
    }

    /// Sets a binding at a registered material group in `1..=3`.
    #[must_use]
    pub fn set_material_bind_group(
        &mut self,
        id: MaterialId,
        target: PassTargetKey,
        group: u32,
        bind_group: wgpu::BindGroup,
    ) -> bool {
        let Some(index) = group
            .checked_sub(1)
            .filter(|&index| index < 3)
            .map(|i| i as usize)
        else {
            return false;
        };
        let Some(material) = self
            .materials
            .get(&(id, target))
            .filter(|m| m.extra_layouts[index].is_some())
        else {
            return false;
        };
        material
            .extra_groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)[index] = Some(bind_group);
        true
    }

    /// Removes all target pipelines for a material ID. Returns whether the ID was registered.
    #[must_use]
    pub fn unregister_material(&mut self, id: MaterialId) -> bool {
        let count = self.materials.len();
        self.materials
            .retain(|(registered, _), _| *registered != id);
        let removed = self.materials.len() != count;
        if removed {
            self.material_names
                .retain(|_, registered| *registered != id);
            self.textures.edit(|entries| {
                entries.material_registrations.remove(&id);
            });
        }
        removed
    }

    /// Removes attachment-specific built-in pipelines lacking a prepared pass.
    /// Recorded commands retain their pipelines independently in wgpu.
    pub fn prune_unused_pipelines(&mut self) -> usize {
        let prior = self.pipelines.len();
        self.pipeline_owners
            .retain(|_, pin| Arc::strong_count(pin) > 1);
        self.pipelines
            .retain(|key, _| self.pipeline_owners.contains_key(key));
        self.layer_pipelines
            .retain(|(key, _, _), _| self.pipeline_owners.contains_key(key));
        if let Some(backdrop) = &mut self.backdrop_pipelines {
            backdrop.retain_targets(|key| self.pipeline_owners.contains_key(key));
        }
        prior - self.pipelines.len()
    }

    pub(super) fn next_registration(&mut self) -> u64 {
        self.registration_serial = self
            .registration_serial
            .checked_add(1)
            .expect("resource revisions exhausted");
        self.registration_serial
    }
}

pub(super) fn immediate_texture_validation<T>(
    operation: impl Future<Output = Result<T, RenderError>>,
) -> Result<T, RenderError> {
    match poll_validation(operation) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(RenderError::AsyncTextureValidation),
    }
}

fn poll_validation<T>(operation: impl Future<Output = T>) -> Poll<T> {
    std::pin::pin!(operation).poll(&mut Context::from_waker(Waker::noop()))
}

fn poll_material_admission(
    name: &str,
    retained: Option<u64>,
    async_method: &str,
    operation: impl Future<
        Output = Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt>,
    >,
) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
    match poll_validation(operation) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(MaterialAdmissionReceipt::rejected(
            name,
            retained,
            None,
            MaterialAdmissionError::CompilationFailed(format!(
                "device validation is asynchronous, use {async_method}"
            )),
        )),
    }
}

fn check_texture_properties(
    dimension: TextureDimension,
    samples: u32,
    usage: TextureUsages,
    view_format: Option<TextureFormat>,
    transfer: ColorTransfer,
) -> Result<(), &'static str> {
    if dimension != TextureDimension::D2 || samples != 1 {
        return Err("use a single-sample 2D backing texture");
    }
    if !usage.contains(TextureUsages::TEXTURE_BINDING) {
        return Err("create the backing texture with TEXTURE_BINDING usage");
    }
    if transfer == ColorTransfer::Srgb {
        let Some(format) = view_format else {
            return Err(
                "use ExternalTextureDesc::from_texture or from_texture_view to declare sRGB samples",
            );
        };
        if format.is_srgb() {
            return Err("sRGB views already decode their samples. Use ColorTransfer::Linear");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn viewport_requires_both_renderer_and_registration_identity() {
        let renderer_id = Arc::new(());
        let handle = ExternalTextureHandle {
            renderer_id: Arc::clone(&renderer_id),
            id: TextureId(4),
            registration: 8,
        };
        assert!(handle.matches(&renderer_id, Some(8)));
        assert!(!handle.matches(&Arc::new(()), Some(8)));
        assert!(!handle.matches(&renderer_id, Some(9)));
        assert!(!handle.matches(&renderer_id, None));
    }

    #[test]
    fn external_texture_requires_a_single_sample_2d_sampleable_backing() {
        let check = |dimension, samples, usage| {
            check_texture_properties(dimension, samples, usage, None, ColorTransfer::Linear)
        };
        let sampled = TextureUsages::TEXTURE_BINDING;
        assert!(check(TextureDimension::D2, 1, sampled).is_ok());
        assert!(check(TextureDimension::D3, 1, sampled).is_err());
        assert!(check(TextureDimension::D2, 4, sampled).is_err());
        assert!(check(TextureDimension::D2, 1, TextureUsages::RENDER_ATTACHMENT).is_err());
    }

    #[test]
    fn encoded_samples_require_a_known_nonlinear_input_to_the_shader() {
        let check = |format, transfer| {
            check_texture_properties(
                TextureDimension::D2,
                1,
                TextureUsages::TEXTURE_BINDING,
                format,
                transfer,
            )
        };
        let unorm = Some(TextureFormat::Rgba8Unorm);
        let srgb = Some(TextureFormat::Rgba8UnormSrgb);
        assert!(check(unorm, ColorTransfer::Srgb).is_ok());
        assert!(check(srgb, ColorTransfer::Srgb).is_err());
        assert!(check(None, ColorTransfer::Srgb).is_err());
        assert!(check(srgb, ColorTransfer::Linear).is_ok());
        assert!(check(None, ColorTransfer::Linear).is_ok());
    }
}
