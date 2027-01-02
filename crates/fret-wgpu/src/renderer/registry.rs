//! Revision-tracked registrations for textures, samplers, and custom materials.

use std::{
    future::Future,
    sync::{Arc, Mutex, PoisonError, atomic::AtomicU64},
    task::{Context, Poll, Waker},
};

use fret_render::{
    ColorTransfer, MaterialAdmissionError, MaterialAdmissionPolicy, MaterialAdmissionReceipt,
    MaterialId, MaterialShaderDigest, MaterialShaderReflection, ShaderFeatureFlags,
    ShaderModuleSource, TextureId, admit_backdrop_material_wesl, admit_material_wesl,
    custom_backdrop_material_wgsl_source, custom_material_wgsl_source,
};
use rustc_hash::FxHashMap;
use wgpu::{ErrorFilter, TextureDimension, TextureFormat, TextureUsages};

use super::resources::{ImageSampler, TextureBinding};
use super::{
    BackdropSampling, ExternalTextureDesc, Material, MaterialDesc, PassTargetKey, RenderError,
    TextureSlot, WgpuUiRenderer, sanitize_padding,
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
                simple_sampling: sampler_desc.simple_sampling(texture.mip_level_count()),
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

    /// Returns Fret's group 1 layout for custom backdrop-sampling materials.
    /// [`fret_render::QUAD_BACKDROP_SHADER_PRELUDE`] provides the WGSL ABI.
    pub fn backdrop_material_layout(&self) -> &wgpu::BindGroupLayout {
        &self.backdrop_material_layout
    }

    /// Looks up the stable ID assigned to a material name by this renderer.
    pub fn material_id(&self, name: &str) -> Option<MaterialId> {
        self.material_names.get(name).copied()
    }

    /// Reports whether `name` already has a registered pipeline for `target`.
    pub fn has_material_for_target(&self, name: &str, target: PassTargetKey) -> bool {
        self.material_names
            .get(name)
            .is_some_and(|&id| self.materials.contains_key(&(id, target)))
    }

    /// Looks up a managed glyph material independently of quad names.
    pub fn glyph_material_id(&self, name: &str) -> Option<MaterialId> {
        self.glyph_material_names.get(name).copied()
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
    /// premultiplied output. Supply layouts from this renderer's device in order starting at group one.
    /// The policy and device determine the last available group. Use [Self::set_material_bind_group] to set their bindings.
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
        self.admit_custom_backdrop_material_wgsl_checked_async(
            name,
            target,
            source,
            BackdropSampling::None,
            extra_bind_group_layouts,
            policy,
            check_layout,
        )
        .await
    }

    /// Validates and installs a backdrop-capable WGSL quad material when the device validates
    /// synchronously. Use [`Self::admit_custom_backdrop_material_wgsl_async`] on browser WebGPU.
    /// When `backdrop` is not [`BackdropSampling::None`], group 1 is Fret's backdrop binding
    /// (`QUAD_BACKDROP_SHADER_PRELUDE`) and `extra_bind_group_layouts` start at group 2.
    pub fn admit_custom_backdrop_material_wgsl(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_backdrop_material_wgsl_async",
            self.admit_custom_backdrop_material_wgsl_async(
                name,
                target,
                source,
                backdrop,
                extra_bind_group_layouts,
                policy,
            ),
        )
    }

    /// Admits authored backdrop-capable WGSL and awaits device validation before publishing the
    /// pipeline. When `backdrop` is active, group 1 is Fret's backdrop binding and user layouts
    /// start at group 2.
    pub async fn admit_custom_backdrop_material_wgsl_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        self.admit_custom_backdrop_material_wgsl_checked_async(
            name,
            target,
            source,
            backdrop,
            extra_bind_group_layouts,
            policy,
            |_| Ok(()),
        )
        .await
    }

    /// Validates and installs a backdrop-capable WGSL quad material synchronously, invoking
    /// `check_layout` against the reflected shader before GPU compilation or pipeline publication.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_custom_backdrop_material_wgsl_checked(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_backdrop_material_wgsl_checked_async",
            self.admit_custom_backdrop_material_wgsl_checked_async(
                name,
                target,
                source,
                backdrop,
                extra_bind_group_layouts,
                policy,
                check_layout,
            ),
        )
    }

    /// Admits authored backdrop-capable WGSL, invokes `check_layout` against the reflected shader
    /// before GPU compilation, and awaits device validation before publishing the pipeline.
    #[allow(clippy::too_many_arguments)]
    pub async fn admit_custom_backdrop_material_wgsl_checked_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        source: &str,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        let backdrop = backdrop.sanitized();
        let policy = &self.enabled_policy(*policy);
        let composed = if backdrop.is_active() {
            custom_backdrop_material_wgsl_source(source, "vs_main", "fs_main", policy)
        } else {
            custom_material_wgsl_source(source, "vs_main", "fs_main", policy)
        }
        .map_err(|error| MaterialAdmissionReceipt::rejected(name, retained, None, error))?;
        self.admit_composed_material_async(
            (name, target, retained),
            composed,
            backdrop,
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
        self.admit_custom_backdrop_material_wesl_checked_async(
            name,
            target,
            modules,
            entry_module,
            features,
            BackdropSampling::None,
            extra_bind_group_layouts,
            policy,
            check_layout,
        )
        .await
    }

    /// Links, validates, and installs a backdrop-capable WESL quad material synchronously.
    /// Use [`Self::admit_custom_backdrop_material_wesl_async`] on browser WebGPU.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_custom_backdrop_material_wesl(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_backdrop_material_wesl_async",
            self.admit_custom_backdrop_material_wesl_async(
                name,
                target,
                modules,
                entry_module,
                features,
                backdrop,
                extra_bind_group_layouts,
                policy,
            ),
        )
    }

    /// Links and admits authored backdrop-capable WESL modules and awaits device validation
    /// before publishing the pipeline.
    #[allow(clippy::too_many_arguments)]
    pub async fn admit_custom_backdrop_material_wesl_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        self.admit_custom_backdrop_material_wesl_checked_async(
            name,
            target,
            modules,
            entry_module,
            features,
            backdrop,
            extra_bind_group_layouts,
            policy,
            |_| Ok(()),
        )
        .await
    }

    /// Links, validates, and installs a backdrop-capable WESL quad material synchronously,
    /// invoking `check_layout` against the reflected shader before GPU compilation.
    #[allow(clippy::too_many_arguments)]
    pub fn admit_custom_backdrop_material_wesl_checked(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        poll_material_admission(
            name,
            retained,
            "admit_custom_backdrop_material_wesl_checked_async",
            self.admit_custom_backdrop_material_wesl_checked_async(
                name,
                target,
                modules,
                entry_module,
                features,
                backdrop,
                extra_bind_group_layouts,
                policy,
                check_layout,
            ),
        )
    }

    /// Links and admits authored backdrop-capable WESL modules, invokes `check_layout` against
    /// the reflected shader before GPU compilation, and awaits device validation.
    #[allow(clippy::too_many_arguments)]
    pub async fn admit_custom_backdrop_material_wesl_checked_async(
        &mut self,
        name: &str,
        target: PassTargetKey,
        modules: &[ShaderModuleSource<'_>],
        entry_module: &str,
        features: ShaderFeatureFlags<'_>,
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let retained = self.previous_material_generation(name, target);
        let backdrop = backdrop.sanitized();
        let policy = &self.enabled_policy(*policy);
        let composed = if backdrop.is_active() {
            admit_backdrop_material_wesl(
                modules,
                entry_module,
                features,
                "vs_main",
                "fs_main",
                policy,
            )
        } else {
            admit_material_wesl(
                modules,
                entry_module,
                features,
                "vs_main",
                "fs_main",
                policy,
            )
        }
        .map_err(|error| MaterialAdmissionReceipt::rejected(name, retained, None, error))?;
        self.admit_composed_material_async(
            (name, target, retained),
            composed,
            backdrop,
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
        backdrop: BackdropSampling,
        extra_bind_group_layouts: &[&wgpu::BindGroupLayout],
        policy: &MaterialAdmissionPolicy,
        check_layout: impl FnOnce(&MaterialShaderReflection) -> Result<(), String>,
    ) -> Result<(MaterialId, MaterialAdmissionReceipt), MaterialAdmissionReceipt> {
        let reject =
            |error| MaterialAdmissionReceipt::rejected(name, retained, Some(&reflection), error);
        let reserved = if backdrop.is_active() { 2 } else { 1 };
        let allowed = policy.extra_groups_after(reserved);
        let supplied = u32::try_from(extra_bind_group_layouts.len()).unwrap_or(u32::MAX);
        if supplied > allowed {
            return Err(reject(MaterialAdmissionError::BindGroupOutOfRange {
                group: supplied.saturating_add(reserved - 1),
                max_group: allowed + reserved - 1,
            }));
        }
        let required = reflection.extra_bind_group_count();
        if required > supplied {
            return Err(reject(MaterialAdmissionError::LayoutMismatch {
                expected_digest: *reflection.digest().as_bytes(),
                detail: format!(
                    "shader requires group {} and {supplied} extra layouts were supplied",
                    required + reserved - 1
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

        Self::check_resources(
            &self.device.limits(),
            self.device.features(),
            &reflection,
            extra_bind_group_layouts.len(),
            if backdrop.is_active() {
                ReservedResources::BACKDROP_QUAD
            } else {
                ReservedResources::QUAD
            },
            policy,
        )
        .map_err(reject)?;
        let pipeline = self
            .compile_material_pipeline(
                target,
                source,
                &reflection,
                extra_bind_group_layouts,
                if backdrop.is_active() {
                    MaterialPipelineKind::BackdropQuad
                } else {
                    MaterialPipelineKind::Quad
                },
            )
            .await
            .map_err(reject)?;
        let desc = MaterialDesc::new(target, pipeline)
            .with_shader_clipping(reflection.uses_fret_clip_coverage())
            .with_batching(!backdrop.is_active())
            .with_padding(policy.padding())
            .with_backdrop(backdrop)
            .with_bind_group_layouts(extra_bind_group_layouts);
        let (id, generation) = self.install_material(name, desc, Some(reflection.digest()), None);
        Ok((
            id,
            MaterialAdmissionReceipt::accepted(name, generation, &reflection),
        ))
    }

    pub(super) fn glyph_material(
        &self,
        id: MaterialId,
        target: PassTargetKey,
    ) -> Result<Arc<Material>, RenderError> {
        let material = self
            .materials
            .get(&(id, target))
            .filter(|m| m.distance_pipeline.is_some())
            .ok_or(RenderError::MissingMaterial(id))?;
        if let Some(i) = material
            .extra_groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .position(Option::is_none)
        {
            return Err(RenderError::MissingMaterialBindGroup(id, i as u32 + 2));
        }
        Ok(material.clone())
    }

    fn enabled_policy(&self, policy: MaterialAdmissionPolicy) -> MaterialAdmissionPolicy {
        let features = self.device.features();
        policy
            .with_allow_f16(features.contains(wgpu::Features::SHADER_F16))
            .with_allow_binding_arrays(features.contains(wgpu::Features::TEXTURE_BINDING_ARRAY))
            .with_allow_subgroups(features.contains(wgpu::Features::SUBGROUP))
    }

    fn check_resources(
        limits: &wgpu::Limits,
        features: wgpu::Features,
        reflection: &MaterialShaderReflection,
        supplied: usize,
        reserved: ReservedResources,
        policy: &MaterialAdmissionPolicy,
    ) -> Result<(), MaterialAdmissionError> {
        use fret_render::MaterialBindingKind::*;
        let allowed = policy.extra_groups_after(reserved.groups).min(
            limits
                .max_bind_groups
                .min(8)
                .saturating_sub(reserved.groups),
        );
        if supplied > allowed as usize {
            return Err(MaterialAdmissionError::BindGroupOutOfRange {
                group: (supplied as u32).saturating_add(reserved.groups - 1),
                max_group: allowed + reserved.groups - 1,
            });
        }
        let mismatch = |detail: String| MaterialAdmissionError::LayoutMismatch {
            expected_digest: *reflection.digest().as_bytes(),
            detail,
        };
        if reflection.extra_bind_group_count() as usize > supplied {
            return Err(mismatch("missing material layout".into()));
        }
        let mut storage = 0;
        let mut uniforms = 0;
        let mut sampled = 0;
        let mut images = 0;
        let mut arrays = 0;
        let mut sampler_arrays = 0;
        for binding in reflection.bindings() {
            if binding.binding() >= limits.max_bindings_per_bind_group {
                return Err(mismatch("binding index exceeds device limit".into()));
            }
            match binding.kind() {
                StorageBufferReadOnly | StorageBufferReadWrite => storage += 1,
                UniformBuffer => uniforms += 1,
                Texture | StorageTexture | TextureBindingArray | StorageTextureBindingArray => {
                    let count = binding.summary().array_len().unwrap_or(1);
                    if matches!(binding.kind(), StorageTexture | StorageTextureBindingArray) {
                        images += count;
                    } else {
                        sampled += count;
                    }
                    if binding.kind() == StorageTextureBindingArray
                        && !features.contains(wgpu::Features::STORAGE_RESOURCE_BINDING_ARRAY)
                    {
                        return Err(mismatch(
                            "storage texture arrays require STORAGE_RESOURCE_BINDING_ARRAY".into(),
                        ));
                    }
                    arrays += binding.summary().array_len().unwrap_or(0);
                }
                SamplerBindingArray => sampler_arrays += binding.summary().array_len().unwrap_or(1),
                Sampler => {}
            }
        }
        if (arrays > 0 || sampler_arrays > 0)
            && !features.contains(wgpu::Features::TEXTURE_BINDING_ARRAY)
        {
            return Err(MaterialAdmissionError::BindingArraysDisallowed);
        }
        for (name, count, limit, used) in [
            (
                "storage buffers",
                storage,
                limits.max_storage_buffers_per_shader_stage,
                2,
            ),
            (
                "uniform buffers",
                uniforms,
                limits.max_uniform_buffers_per_shader_stage,
                reserved.uniforms,
            ),
            (
                "sampled textures",
                sampled,
                limits.max_sampled_textures_per_shader_stage,
                reserved.sampled,
            ),
            (
                "samplers",
                reflection.sampler_binding_count(),
                limits.max_samplers_per_shader_stage,
                reserved.samplers,
            ),
            (
                "storage textures",
                images,
                limits.max_storage_textures_per_shader_stage,
                0,
            ),
            (
                "texture array elements",
                arrays,
                limits.max_binding_array_elements_per_shader_stage,
                0,
            ),
            (
                "sampler array elements",
                sampler_arrays,
                limits.max_binding_array_sampler_elements_per_shader_stage,
                0,
            ),
        ] {
            if count > limit.saturating_sub(used) {
                return Err(mismatch(format!(
                    "{count} {name} exceed device budget of {limit} minus {used} reserved"
                )));
            }
        }
        Ok(())
    }

    /// Registers both coverage and distance variants atomically on synchronous backends.
    pub fn register_glyph_material(
        &mut self,
        name: &str,
        desc: super::GlyphMaterialDesc<'_>,
    ) -> Result<MaterialId, RenderError> {
        match poll_validation(self.register_glyph_material_async(name, desc)) {
            Poll::Ready(result) => result,
            Poll::Pending => Err(MaterialAdmissionError::CompilationFailed(
                "use register_glyph_material_async on asynchronous backends".into(),
            )
            .into()),
        }
    }

    /// Validates the isolated user module before linking the renderer's private atlas code.
    pub async fn register_glyph_material_async(
        &mut self,
        name: &str,
        desc: super::GlyphMaterialDesc<'_>,
    ) -> Result<MaterialId, RenderError> {
        let super::GlyphMaterialDesc {
            target,
            source,
            bind_group_layouts: layouts,
            policy,
        } = desc;
        self.validate_target(target)?;
        let policy = self.enabled_policy(policy);
        let (source, reflection) = fret_render::custom_glyph_material_wgsl_source(source, &policy)?;
        Self::check_resources(
            &self.device.limits(),
            self.device.features(),
            &reflection,
            layouts.len(),
            ReservedResources::GLYPH,
            &policy,
        )?;
        if self.registration_serial == u64::MAX || self.next_material_id == u32::MAX {
            return Err(MaterialAdmissionError::CompilationFailed(
                "material registration capacity exhausted".into(),
            )
            .into());
        }
        let memory = self.device.push_error_scope(ErrorFilter::OutOfMemory);
        let internal = self.device.push_error_scope(ErrorFilter::Internal);
        let validation = self.device.push_error_scope(ErrorFilter::Validation);
        let _ = self
            .device
            .create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("fret.wgpu.material.shader"),
                source: wgpu::ShaderSource::Wgsl(source.as_str().into()),
            });
        let validation = validation.pop();
        let internal = internal.pop();
        let memory = memory.pop();
        if let Some(error) = validation.await.or(internal.await).or(memory.await) {
            return Err(MaterialAdmissionError::CompilationFailed(error.to_string()).into());
        }
        let link = |index| {
            let builtins = super::pipeline::BuiltinShaders::source(index);
            let (prefix, suffix) = builtins
                .split_once("/* managed glyph hook */ return base_color;")
                .expect("glyph shader hook");
            let mut linked = source.clone();
            linked.extend([
                "
", prefix, GLYPH_HOOK, suffix,
            ]);
            linked
        };
        let coverage = self
            .compile_material_pipeline(
                target,
                link(super::pipeline::BuiltinShaders::GLYPH),
                &reflection,
                layouts,
                MaterialPipelineKind::Glyph { distance: false },
            )
            .await?;
        let distance = self
            .compile_material_pipeline(
                target,
                link(super::pipeline::BuiltinShaders::DISTANCE_GLYPH),
                &reflection,
                layouts,
                MaterialPipelineKind::Glyph { distance: true },
            )
            .await?;
        let desc = MaterialDesc::new(target, coverage)
            .with_bind_group_layouts(layouts)
            .with_shader_clipping(true)
            .with_batching(true);
        Ok(self
            .install_material(name, desc, Some(reflection.digest()), Some(distance))
            .0)
    }

    /// Releases all registered targets of a managed glyph material.
    #[must_use]
    pub fn unregister_glyph_material(&mut self, id: MaterialId) -> bool {
        self.glyph_material_names.values().any(|&key| key == id) && self.remove_material(id)
    }

    async fn compile_material_pipeline(
        &self,
        target: PassTargetKey,
        source: String,
        reflection: &MaterialShaderReflection,
        extra_layouts: &[&wgpu::BindGroupLayout],
        kind: MaterialPipelineKind,
    ) -> Result<wgpu::RenderPipeline, MaterialAdmissionError> {
        let device = &self.device;
        let memory = device.push_error_scope(ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(ErrorFilter::Internal);
        let validation = device.push_error_scope(ErrorFilter::Validation);
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("fret.wgpu.material.shader"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let mut layouts = vec![Some(self.material_layout())];
        match kind {
            MaterialPipelineKind::Quad => {}
            MaterialPipelineKind::BackdropQuad => {
                layouts.push(Some(self.backdrop_material_layout()));
            }
            MaterialPipelineKind::Glyph { distance } => {
                layouts.push(Some(if distance {
                    &self.sdf_layout
                } else {
                    &self.textures_layout
                }));
            }
        }
        layouts.extend(extra_layouts.iter().copied().map(Some));
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("fret.wgpu.material.pipeline_layout"),
            bind_group_layouts: &layouts,
            immediate_size: 0,
        });
        // Validate opaque layouts (including unused entries) and the module first.
        let validation = validation.pop();
        let internal = internal.pop();
        let memory = memory.pop();
        if let Some(error) = validation.await.or(internal.await).or(memory.await) {
            return Err(MaterialAdmissionError::CompilationFailed(error.to_string()));
        }
        let memory = device.push_error_scope(ErrorFilter::OutOfMemory);
        let internal = device.push_error_scope(ErrorFilter::Internal);
        let validation = device.push_error_scope(ErrorFilter::Validation);
        let is_glyph = matches!(kind, MaterialPipelineKind::Glyph { .. });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fret.wgpu.material.pipeline"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some(if is_glyph {
                    "vs_main"
                } else {
                    reflection.vertex_entry()
                }),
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
                entry_point: Some(match kind {
                    MaterialPipelineKind::Glyph { distance: true } => "fs_distance",
                    MaterialPipelineKind::Glyph { distance: false } => "fs_main",
                    MaterialPipelineKind::Quad | MaterialPipelineKind::BackdropQuad => {
                        reflection.fragment_entry()
                    }
                }),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: if is_glyph {
                        super::pipeline::coverage_constants(target)
                    } else {
                        &[]
                    },
                    ..Default::default()
                },
                targets: &[Some(wgpu::ColorTargetState {
                    format: target.color_format(),
                    blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: self.raw_pipeline_cache(),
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
    /// Returns the pending ID zero if the target is unsupported or the layout exceeds device limits.
    pub fn register_material(&mut self, name: &str, desc: MaterialDesc<'_>) -> MaterialId {
        self.try_register_material(name, desc)
            .unwrap_or(MaterialId(0))
    }

    /// Checks target compatibility and layout count for a host-created pipeline before publication.
    pub fn try_register_material(
        &mut self,
        name: &str,
        desc: MaterialDesc<'_>,
    ) -> Result<MaterialId, RenderError> {
        self.validate_target(desc.target)?;
        let reserved = if desc.backdrop.is_active() { 2 } else { 1 };
        let allowed = self
            .device
            .limits()
            .max_bind_groups
            .min(8)
            .saturating_sub(reserved);
        if desc.extra_layouts.len() > allowed as usize {
            return Err(MaterialAdmissionError::BindGroupOutOfRange {
                group: (desc.extra_layouts.len() as u32).saturating_add(reserved - 1),
                max_group: allowed + reserved - 1,
            }
            .into());
        }
        Ok(self.install_material(name, desc, None, None).0)
    }

    fn install_material(
        &mut self,
        name: &str,
        desc: MaterialDesc<'_>,
        digest: Option<MaterialShaderDigest>,
        distance_pipeline: Option<wgpu::RenderPipeline>,
    ) -> (MaterialId, u64) {
        let MaterialDesc {
            target,
            pipeline,
            shader_clipped,
            batchable,
            padding,
            backdrop,
            extra_layouts,
        } = desc;
        let padding = sanitize_padding(padding);
        let backdrop = backdrop.sanitized();
        let names = if distance_pipeline.is_some() {
            &mut self.glyph_material_names
        } else {
            &mut self.material_names
        };
        let id = if let Some(&id) = names.get(name) {
            id
        } else {
            let id = MaterialId(self.next_material_id);
            self.next_material_id = self
                .next_material_id
                .checked_add(1)
                .expect("material IDs exhausted");
            names.insert(name.into(), id);
            id
        };
        let key = (id, target);
        let extra_layouts: Vec<_> = extra_layouts
            .into_iter()
            .map(|layout| layout.cloned())
            .collect();
        let mut extra_groups = vec![None; extra_layouts.len()];
        if let Some(material) = self.materials.get(&key)
            && material.backdrop.is_active() == backdrop.is_active()
        {
            let old = material
                .extra_groups
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            for index in 0..extra_groups.len() {
                if material.extra_layouts.get(index) == Some(&extra_layouts[index]) {
                    extra_groups[index] = old[index].clone();
                }
            }
        }
        let revision = self.next_registration();
        self.materials.insert(
            key,
            Arc::new(Material {
                distance_pipeline,
                revision,
                content_revision: AtomicU64::new(0),
                pipeline,
                shader_clipped,
                enforce_rect_scissor: digest.is_some(),
                batchable,
                padding,
                backdrop,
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

    /// Sets a user binding after the reserved quad, backdrop, or glyph groups.
    #[must_use]
    pub fn set_material_bind_group(
        &mut self,
        id: MaterialId,
        target: PassTargetKey,
        group: u32,
        bind_group: wgpu::BindGroup,
    ) -> bool {
        let Some(material) = self.materials.get(&(id, target)) else {
            return false;
        };
        let first = material.first_user_group();
        let Some(index) = group.checked_sub(first).map(|i| i as usize) else {
            return false;
        };
        if !material
            .extra_layouts
            .get(index)
            .is_some_and(Option::is_some)
        {
            return false;
        }
        material
            .extra_groups
            .lock()
            .unwrap_or_else(PoisonError::into_inner)[index] = Some(bind_group);
        material.bump_content_revision();
        true
    }

    /// Sets a user binding at `group` across every registered target for `id` that accepts it.
    /// Returns the number of targets updated.
    #[must_use]
    pub fn set_material_bind_group_all_targets(
        &mut self,
        id: MaterialId,
        group: u32,
        bind_group: wgpu::BindGroup,
    ) -> usize {
        let mut updated = 0;
        for (&(registered, _), material) in &self.materials {
            if registered != id {
                continue;
            }
            let first = material.first_user_group();
            let Some(index) = group.checked_sub(first).map(|i| i as usize) else {
                continue;
            };
            if !material
                .extra_layouts
                .get(index)
                .is_some_and(Option::is_some)
            {
                continue;
            }
            material
                .extra_groups
                .lock()
                .unwrap_or_else(PoisonError::into_inner)[index] = Some(bind_group.clone());
            material.bump_content_revision();
            updated += 1;
        }
        updated
    }

    /// Removes all target pipelines for a material ID. Returns whether the ID was registered.
    #[must_use]
    pub fn unregister_material(&mut self, id: MaterialId) -> bool {
        self.material_names.values().any(|&key| key == id) && self.remove_material(id)
    }

    fn remove_material(&mut self, id: MaterialId) -> bool {
        let count = self.materials.len();
        self.materials
            .retain(|(registered, _), _| *registered != id);
        let removed = self.materials.len() != count;
        if removed {
            self.glyph_material_names
                .retain(|_, registered| *registered != id);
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

#[derive(Clone, Copy)]
struct ReservedResources {
    groups: u32,
    uniforms: u32,
    sampled: u32,
    samplers: u32,
}

impl ReservedResources {
    const QUAD: Self = Self {
        groups: 1,
        uniforms: 1,
        sampled: 0,
        samplers: 0,
    };
    const BACKDROP_QUAD: Self = Self {
        groups: 2,
        uniforms: 2,
        sampled: 2,
        samplers: 1,
    };
    const GLYPH: Self = Self {
        groups: 2,
        uniforms: 1,
        sampled: 1,
        samplers: 1,
    };
}

#[derive(Clone, Copy)]
enum MaterialPipelineKind {
    Quad,
    BackdropQuad,
    Glyph { distance: bool },
}

pub(super) fn immediate_texture_validation<T>(
    operation: impl Future<Output = Result<T, RenderError>>,
) -> Result<T, RenderError> {
    match poll_validation(operation) {
        Poll::Ready(result) => result,
        Poll::Pending => Err(RenderError::AsyncTextureValidation),
    }
}

pub(super) fn poll_validation<T>(operation: impl Future<Output = T>) -> Poll<T> {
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
        if format.has_srgb_suffix() {
            return Err("sRGB views already decode their samples. Use ColorTransfer::Linear");
        }
    }
    Ok(())
}

// Linked only after the standalone module validates without any renderer bindings.
const GLYPH_HOOK: &str = r"
    let address = fret_aux_record(refs.x);
    let info = fret_instances[address + 2u];
    let payload = array<vec4<u32>,4>(fret_instances[address+3u],fret_instances[address+4u],fret_instances[address+5u],fret_instances[address+6u]);
    let run_uv = vec2<f32>((f32(info.x)+input.unit.x)/max(f32(info.y),1.0),input.unit.y);
    let data = GlyphMaterialInput(input.unit,run_uv,input.position.xy,color,mask,sd,info.x,info.x,info.y,info.y,fret_globals.time_seconds,refs.w & 255u);
    return fret_apply_glyph_material(data,payload);
";

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn glyph_registration_rejects_exhausted_counters_before_compilation() {
        let (adapter, device, _) = super::super::noop_device();
        let mut renderer = WgpuUiRenderer::new(&device, &adapter).unwrap();
        let target = PassTargetKey::new(TextureFormat::Rgba8Unorm);
        for (serial, next) in [(u64::MAX, 1), (0, u32::MAX)] {
            renderer.registration_serial = serial;
            renderer.next_material_id = next;
            let error = renderer.register_glyph_material("overflow",super::super::GlyphMaterialDesc::new(target,
                "fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {return input.color;}")).unwrap_err();
            assert!(error.to_string().contains("capacity exhausted"), "{error}");
            assert!(renderer.glyph_material_id("overflow").is_none());
        }
    }

    #[test]
    fn storage_and_sampled_texture_limits_are_independent_after_reserving_the_atlas() {
        let policy = MaterialAdmissionPolicy::native_with_resource_permissions(true, false, false);
        let source = "@group(2) @binding(0) var tex: texture_2d<f32>;
            @group(2) @binding(1) var dst: texture_storage_2d<rgba8unorm,write>;
            @group(2) @binding(2) var outputs: binding_array<texture_storage_2d<rgba8unorm,write>, 3>;
            fn fret_glyph_material(input: GlyphMaterialInput) -> vec4f {return input.color;}";
        let reflection = fret_render::admit_glyph_material_wgsl(source, &policy).unwrap();
        let mut limits = wgpu::Limits {
            max_sampled_textures_per_shader_stage: 2,
            max_storage_textures_per_shader_stage: 4,
            max_binding_array_elements_per_shader_stage: 3,
            ..Default::default()
        };
        let check = |limits: &wgpu::Limits, features| {
            WgpuUiRenderer::check_resources(
                limits,
                features,
                &reflection,
                1,
                ReservedResources::GLYPH,
                &policy,
            )
        };
        let textures = wgpu::Features::TEXTURE_BINDING_ARRAY;
        let storage = wgpu::Features::STORAGE_RESOURCE_BINDING_ARRAY;
        assert!(
            check(&limits, textures)
                .unwrap_err()
                .to_string()
                .contains("STORAGE_RESOURCE_BINDING_ARRAY")
        );
        assert!(check(&limits, storage).is_err());
        check(&limits, textures | storage).unwrap();
        limits.max_sampled_textures_per_shader_stage = 1;
        assert!(
            check(&limits, textures | storage)
                .unwrap_err()
                .to_string()
                .contains("sampled textures")
        );
        limits.max_sampled_textures_per_shader_stage = 2;
        limits.max_storage_textures_per_shader_stage = 3;
        assert!(
            check(&limits, textures | storage)
                .unwrap_err()
                .to_string()
                .contains("storage textures")
        );
    }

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
