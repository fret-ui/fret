#![forbid(unsafe_code)]

use std::fmt;

mod compose;
mod digest;
mod material;
mod prelude;
#[cfg(test)]
mod tests;

pub(crate) use digest::Sha256;
pub use material::{
    admit_backdrop_material_wesl, admit_backdrop_material_wgsl, admit_glyph_material_wesl,
    admit_glyph_material_wgsl, admit_material_wesl, admit_material_wgsl,
    custom_backdrop_material_wgsl_source, custom_glyph_material_wgsl_source,
    custom_material_wgsl_source,
};
pub use prelude::{
    FRAME_SHADER_PRELUDE, GLYPH_SHADER_PRELUDE, QUAD_BACKDROP_SHADER_PRELUDE, QUAD_SHADER_PRELUDE,
};

/// An injected shader module. Paths use `package::module` notation.
#[derive(Debug, Clone, Copy)]
pub struct ShaderModuleSource<'a> {
    pub(crate) path: &'a str,
    pub(crate) source: &'a str,
}

impl<'a> ShaderModuleSource<'a> {
    /// Qualified module name used by imports.
    pub const fn path(&self) -> &'a str {
        self.path
    }

    /// Shader source with optional imports and feature guards.
    pub const fn source(&self) -> &'a str {
        self.source
    }

    /// Associates source text with its qualified module name.
    pub const fn new(path: &'a str, source: &'a str) -> Self {
        Self { path, source }
    }
}

/// Enabled compile-time features. Any unlisted feature evaluates to false.
#[derive(Debug, Default, Clone, Copy)]
pub struct ShaderFeatureFlags<'a> {
    enabled: &'a [&'a str],
}

impl<'a> ShaderFeatureFlags<'a> {
    /// Enables the given feature names when evaluating guards.
    pub const fn new(enabled: &'a [&'a str]) -> Self {
        Self { enabled }
    }
}

/// Failures while resolving shader imports or parsing composition directives.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ShaderComposeError {
    /// A requested module was not supplied to the composer.
    MissingModule {
        /// Qualified path of the missing module.
        module: String,
    },
    /// Multiple sources declared the same module path.
    DuplicateModule {
        /// Qualified path declared more than once.
        module: String,
    },
    /// An import led back to a module already being resolved.
    ImportCycle {
        /// Module paths in import order, ending with the repeated path.
        chain: Vec<String>,
    },
    /// An imported symbol does not exist in the named module.
    MissingSymbol {
        /// Qualified path of the module that was expected to declare the symbol.
        module: String,
        /// Name of the requested declaration.
        symbol: String,
    },
    /// Two emitted declarations would occupy the same WGSL name.
    DuplicateSymbol {
        /// Name shared by the declarations.
        symbol: String,
        /// Module path of the first declaration.
        first: String,
        /// Module path of the conflicting declaration.
        second: String,
    },
    /// A module contained unexpected syntax during composition.
    Syntax {
        /// Qualified path of the module with the error.
        module: String,
        /// Byte offset into the module source.
        offset: usize,
        /// Description of the syntax expected there.
        expected: &'static str,
    },
}

impl fmt::Display for ShaderComposeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingModule { module } => write!(formatter, "missing shader module {module}"),
            Self::DuplicateModule { module } => {
                write!(formatter, "duplicate shader module {module}")
            }
            Self::ImportCycle { chain } => {
                write!(formatter, "shader import cycle: {}", chain.join(" -> "))
            }
            Self::MissingSymbol { module, symbol } => write!(
                formatter,
                "shader module {module} does not declare {symbol}"
            ),
            Self::DuplicateSymbol {
                symbol,
                first,
                second,
            } => write!(
                formatter,
                "shader symbol {symbol} is declared in {first} and {second}"
            ),
            Self::Syntax {
                module,
                offset,
                expected,
            } => write!(
                formatter,
                "shader module {module} at byte {offset}: expected {expected}"
            ),
        }
    }
}

impl std::error::Error for ShaderComposeError {}

/// Links selected declarations into a single WGSL global namespace at build or registration time.
/// Supports named imports, the `fret::prelude` material ABI, the `fret::frame` built-in ABI,
/// and module-scope `@if` guards on items and blocks.
/// A downstream WGSL implementation validates types, bindings, and entry points.
#[derive(Debug, Clone, Copy)]
pub struct ShaderComposer<'a> {
    modules: &'a [ShaderModuleSource<'a>],
}

const MAX_PORTABLE_MATERIAL_GROUP: u32 = 3;
const MAX_NATIVE_MATERIAL_GROUP: u32 = 7;
const PAYLOAD_WORD_BYTES: usize = 4;
const PAYLOAD_SLOT_BYTES: usize = 4 * PAYLOAD_WORD_BYTES;
const MAX_PAYLOAD_BYTES: usize = 4 * PAYLOAD_SLOT_BYTES;

/// SHA-256 fingerprint of authored WGSL, the selected entry points, and its layout span.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MaterialShaderDigest([u8; 32]);

/// Limits for admitting authored material source before backend compilation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialAdmissionPolicy {
    max_group: u32,
    allow_binding_arrays: bool,
    allow_f16: bool,
    allow_subgroups: bool,
    max_source_bytes: usize,
    max_module_count: usize,
    max_extra_bind_groups: u32,
    max_bindings_per_group: u32,
    max_texture_bindings: u32,
    max_sampler_bindings: u32,
    max_storage_buffer_bindings: u32,
    max_uniform_buffer_bindings: u32,
    max_payload_bytes: usize,
    max_statement_complexity: usize,
    allow_storage_textures: bool,
    allow_read_write_storage: bool,
    allow_atomics: bool,
    padding_bits: u32,
}

impl Default for MaterialAdmissionPolicy {
    fn default() -> Self {
        Self::portable()
    }
}

impl MaterialAdmissionPolicy {
    /// WebGPU baseline with four total groups and no optional shader features.
    pub const fn portable() -> Self {
        Self::with_resource_permissions(false, false, false)
    }

    /// Opt-in upper bounds for native hosts with up to eight total groups.
    /// Hosts must intersect these permissions with enabled device capabilities.
    pub const fn native() -> Self {
        Self::native_with_resource_permissions(false, false, false)
    }

    /// Native budgets with explicit resource permissions. As for the portable
    /// constructor, tightening a policy can only remove permissions.
    pub const fn native_with_resource_permissions(
        allow_storage_textures: bool,
        allow_read_write_storage: bool,
        allow_atomics: bool,
    ) -> Self {
        Self {
            max_group: MAX_NATIVE_MATERIAL_GROUP,
            max_extra_bind_groups: MAX_NATIVE_MATERIAL_GROUP,
            max_bindings_per_group: 16,
            max_texture_bindings: 16,
            max_sampler_bindings: 16,
            max_storage_buffer_bindings: 8,
            max_uniform_buffer_bindings: 12,
            allow_binding_arrays: true,
            allow_f16: true,
            allow_subgroups: true,
            ..Self::with_resource_permissions(
                allow_storage_textures,
                allow_read_write_storage,
                allow_atomics,
            )
        }
    }

    /// Creates a host policy with default budgets and explicit permissions for storage
    /// textures, writable storage buffers, and atomics, in that order.
    pub const fn with_resource_permissions(
        allow_storage_textures: bool,
        allow_read_write_storage: bool,
        allow_atomics: bool,
    ) -> Self {
        Self {
            max_source_bytes: 65_536,
            max_module_count: 16,
            max_group: MAX_PORTABLE_MATERIAL_GROUP,
            max_extra_bind_groups: MAX_PORTABLE_MATERIAL_GROUP,
            allow_binding_arrays: false,
            allow_f16: false,
            allow_subgroups: false,
            max_bindings_per_group: 8,
            max_texture_bindings: 4,
            max_sampler_bindings: 4,
            max_storage_buffer_bindings: 2,
            max_uniform_buffer_bindings: 4,
            max_payload_bytes: MAX_PAYLOAD_BYTES,
            max_statement_complexity: 2_048,
            allow_storage_textures,
            allow_read_write_storage,
            allow_atomics,
            padding_bits: 0.0f32.to_bits(),
        }
    }

    /// Configures symmetric logical quad expansion padding (in dp) for admitted materials
    /// whose fragment shader renders outside the nominal draw bounds (for example soft shadows
    /// or glows). Non-finite or negative values clamp to `0.0`.
    #[must_use]
    pub fn with_padding(mut self, padding: f32) -> Self {
        let padding = if padding.is_finite() && padding > 0.0 {
            padding
        } else {
            0.0
        };
        self.padding_bits = padding.to_bits();
        self
    }

    /// Logical quad expansion padding (in dp) applied to materials admitted under this policy.
    #[must_use]
    pub const fn padding(&self) -> f32 {
        f32::from_bits(self.padding_bits)
    }

    /// Intersects both policies, keeping the smaller limits and shared permissions.
    #[must_use]
    pub fn tighten(self, other: Self) -> Self {
        let mut policy = self
            .with_max_source_bytes(other.max_source_bytes)
            .with_max_module_count(other.max_module_count)
            .with_max_extra_bind_groups(other.max_extra_bind_groups)
            .with_max_bindings_per_group(other.max_bindings_per_group)
            .with_max_texture_bindings(other.max_texture_bindings)
            .with_max_sampler_bindings(other.max_sampler_bindings)
            .with_max_storage_buffer_bindings(other.max_storage_buffer_bindings)
            .with_max_uniform_buffer_bindings(other.max_uniform_buffer_bindings)
            .with_max_payload_bytes(other.max_payload_bytes)
            .with_max_statement_complexity(other.max_statement_complexity);
        policy.max_group = policy.max_group.min(other.max_group);
        policy.allow_binding_arrays &= other.allow_binding_arrays;
        policy.allow_f16 &= other.allow_f16;
        policy.allow_subgroups &= other.allow_subgroups;
        policy.allow_storage_textures &= other.allow_storage_textures;
        policy.allow_read_write_storage &= other.allow_read_write_storage;
        policy.allow_atomics &= other.allow_atomics;
        policy
    }

    /// Returns the byte budget for all submitted sources.
    pub const fn max_source_bytes(&self) -> usize {
        self.max_source_bytes
    }

    /// Reduces the source byte budget to at most the given limit.
    #[must_use]
    pub fn with_max_source_bytes(mut self, limit: usize) -> Self {
        self.max_source_bytes = self.max_source_bytes.min(limit);
        self
    }

    /// Returns the budget for submitted modules, including the entry module.
    pub const fn max_module_count(&self) -> usize {
        self.max_module_count
    }

    /// Reduces the module count budget to at most the given limit.
    #[must_use]
    pub fn with_max_module_count(mut self, limit: usize) -> Self {
        self.max_module_count = self.max_module_count.min(limit);
        self
    }

    /// Maximum extra layouts after accounting for the renderer-owned prefix.
    pub const fn extra_groups_after(&self, reserved: u32) -> u32 {
        let available = (self.max_group + 1).saturating_sub(reserved);
        if available < self.max_extra_bind_groups {
            available
        } else {
            self.max_extra_bind_groups
        }
    }

    /// Returns the layout budget after reserved groups, further limited by the ABI.
    pub const fn max_extra_bind_groups(&self) -> u32 {
        self.max_extra_bind_groups
    }

    /// Reduces the number of available material groups within this tier.
    #[must_use]
    pub fn with_max_extra_bind_groups(mut self, limit: u32) -> Self {
        self.max_extra_bind_groups = self.max_extra_bind_groups.min(limit);
        self
    }

    /// Returns the binding count budget per material-owned bind group.
    pub const fn max_bindings_per_group(&self) -> u32 {
        self.max_bindings_per_group
    }

    /// Reduces the per-group binding count budget to at most the given limit.
    #[must_use]
    pub fn with_max_bindings_per_group(mut self, limit: u32) -> Self {
        self.max_bindings_per_group = self.max_bindings_per_group.min(limit);
        self
    }

    /// Returns the total sampled and storage texture binding budget.
    pub const fn max_texture_bindings(&self) -> u32 {
        self.max_texture_bindings
    }

    /// Reduces the total texture binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_texture_bindings(mut self, limit: u32) -> Self {
        self.max_texture_bindings = self.max_texture_bindings.min(limit);
        self
    }

    /// Returns the total sampler binding budget.
    pub const fn max_sampler_bindings(&self) -> u32 {
        self.max_sampler_bindings
    }

    /// Reduces the total sampler binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_sampler_bindings(mut self, limit: u32) -> Self {
        self.max_sampler_bindings = self.max_sampler_bindings.min(limit);
        self
    }

    /// Returns the total read-only and writable storage buffer binding budget.
    pub const fn max_storage_buffer_bindings(&self) -> u32 {
        self.max_storage_buffer_bindings
    }

    /// Reduces the total storage buffer binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_storage_buffer_bindings(mut self, limit: u32) -> Self {
        self.max_storage_buffer_bindings = self.max_storage_buffer_bindings.min(limit);
        self
    }

    /// Returns the total uniform buffer binding budget.
    pub const fn max_uniform_buffer_bindings(&self) -> u32 {
        self.max_uniform_buffer_bindings
    }

    /// Reduces the total uniform buffer binding budget to at most the given limit.
    #[must_use]
    pub fn with_max_uniform_buffer_bindings(mut self, limit: u32) -> Self {
        self.max_uniform_buffer_bindings = self.max_uniform_buffer_bindings.min(limit);
        self
    }

    /// Returns the byte limit within the 64-byte instance payload.
    pub const fn max_payload_bytes(&self) -> usize {
        self.max_payload_bytes
    }

    /// Reduces the payload budget within the 64-byte ABI ceiling.
    #[must_use]
    pub fn with_max_payload_bytes(mut self, limit: usize) -> Self {
        self.max_payload_bytes = self.max_payload_bytes.min(limit);
        self
    }

    /// Returns the budget for the authored shader's static statement and expression complexity score.
    pub const fn max_statement_complexity(&self) -> usize {
        self.max_statement_complexity
    }

    /// Reduces the static statement and expression complexity budget to at most the given limit.
    #[must_use]
    pub fn with_max_statement_complexity(mut self, limit: usize) -> Self {
        self.max_statement_complexity = self.max_statement_complexity.min(limit);
        self
    }

    /// Returns whether the host permits resource binding arrays.
    pub const fn allow_binding_arrays(&self) -> bool {
        self.allow_binding_arrays
    }

    /// Disables resource binding arrays when false. A previous restriction cannot be lifted.
    #[must_use]
    pub const fn with_allow_binding_arrays(mut self, allowed: bool) -> Self {
        self.allow_binding_arrays &= allowed;
        self
    }

    /// Returns whether the host permits the f16 extension.
    pub const fn allow_f16(&self) -> bool {
        self.allow_f16
    }

    /// Disables the f16 extension when false. A previous restriction cannot be lifted.
    #[must_use]
    pub const fn with_allow_f16(mut self, allowed: bool) -> Self {
        self.allow_f16 &= allowed;
        self
    }

    /// Returns whether the host permits the subgroups extension.
    pub const fn allow_subgroups(&self) -> bool {
        self.allow_subgroups
    }

    /// Disables the subgroups extension when false. A previous restriction cannot be lifted.
    #[must_use]
    pub const fn with_allow_subgroups(mut self, allowed: bool) -> Self {
        self.allow_subgroups &= allowed;
        self
    }

    /// Returns whether the host permits storage textures.
    pub const fn allow_storage_textures(&self) -> bool {
        self.allow_storage_textures
    }

    /// Returns whether the host permits writable storage buffers.
    pub const fn allow_read_write_storage(&self) -> bool {
        self.allow_read_write_storage
    }

    /// Returns whether the host permits atomic types and operations.
    pub const fn allow_atomics(&self) -> bool {
        self.allow_atomics
    }
}

/// Resource kind for a material-owned binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MaterialBindingKind {
    /// A buffer declared in the uniform address space.
    UniformBuffer,
    /// A storage buffer with read-only access.
    StorageBufferReadOnly,
    /// A storage buffer with write access.
    StorageBufferReadWrite,
    /// A sampled, depth, multisampled, or external texture.
    Texture,
    /// A storage texture.
    StorageTexture,
    /// A regular or comparison sampler.
    Sampler,
    /// A fixed-size array of sampled texture bindings.
    TextureBindingArray,
    /// A fixed-size array of storage texture bindings.
    StorageTextureBindingArray,
    /// A fixed-size array of regular or comparison sampler bindings.
    SamplerBindingArray,
}

/// Reflected resource type and array cardinality of one binding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MaterialBindingSummary {
    kind: MaterialBindingKind,
    array_len: Option<u32>,
}

impl MaterialBindingSummary {
    /// Resource type including binding arrays.
    pub const fn kind(self) -> MaterialBindingKind {
        self.kind
    }
    /// Fixed element count for an array or None for an individual binding.
    pub const fn array_len(self) -> Option<u32> {
        self.array_len
    }
}

/// One binding declared by an authored shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialBindingReflection {
    group: u32,
    binding: u32,
    summary: MaterialBindingSummary,
    name: String,
}

impl MaterialBindingReflection {
    /// Returns the material-owned bind group index.
    pub const fn group(&self) -> u32 {
        self.group
    }

    /// Returns the binding index within the group.
    pub const fn binding(&self) -> u32 {
        self.binding
    }

    /// Returns the resource kind of the binding.
    pub const fn kind(&self) -> MaterialBindingKind {
        self.summary.kind
    }

    /// Returns the binding type and its reflected array length.
    pub const fn summary(&self) -> MaterialBindingSummary {
        self.summary
    }

    /// Returns the WGSL variable name.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// One named payload field from a material's @payload annotation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialPayloadFieldReflection {
    name: String,
    offset_bytes: u32,
    size_bytes: u32,
}

impl MaterialPayloadFieldReflection {
    /// Returns the name in the payload annotation.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the index of the first 16-byte slot containing the field.
    pub const fn slot_index(&self) -> u32 {
        self.offset_bytes / PAYLOAD_SLOT_BYTES as u32
    }

    /// Returns the starting byte offset in the instance payload.
    pub const fn offset_bytes(&self) -> u32 {
        self.offset_bytes
    }

    /// Returns the size of the annotated field in bytes.
    pub const fn size_bytes(&self) -> u32 {
        self.size_bytes
    }
}

/// Static metadata for the authored portion of a material shader.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialShaderReflection {
    digest: MaterialShaderDigest,
    vertex_entry: String,
    fragment_entry: String,
    bindings: Vec<MaterialBindingReflection>,
    payload_fields: Vec<MaterialPayloadFieldReflection>,
    extra_bind_group_count: u32,
    texture_binding_count: u32,
    sampler_binding_count: u32,
    statement_complexity: usize,
    source_bytes: usize,
    uses_fret_clip_coverage: bool,
    payload_words_referenced: u16,
}

impl MaterialShaderReflection {
    /// Returns the canonical digest for the admitted source and entry points.
    pub const fn digest(&self) -> MaterialShaderDigest {
        self.digest
    }

    /// Returns the selected vertex entry name, empty for managed glyph materials.
    pub fn vertex_entry(&self) -> &str {
        &self.vertex_entry
    }

    /// Returns the selected fragment entry name or managed glyph function.
    pub fn fragment_entry(&self) -> &str {
        &self.fragment_entry
    }

    /// Returns material-owned bindings sorted by group and binding index.
    pub fn bindings(&self) -> &[MaterialBindingReflection] {
        &self.bindings
    }

    /// Returns the named payload fields in annotation order.
    pub fn payload_fields(&self) -> &[MaterialPayloadFieldReflection] {
        &self.payload_fields
    }

    /// Returns the number of layout positions needed after the reserved groups.
    pub const fn extra_bind_group_count(&self) -> u32 {
        self.extra_bind_group_count
    }

    /// Returns the number of texture resources, counting individual array elements.
    pub const fn texture_binding_count(&self) -> u32 {
        self.texture_binding_count
    }

    /// Returns the number of regular and comparison sampler bindings.
    pub const fn sampler_binding_count(&self) -> u32 {
        self.sampler_binding_count
    }

    /// Returns the static complexity score for statements, expressions, calls, branches, and loops.
    /// Statement terminators, calls, and expression operators inside function bodies cost one point
    /// each; conditional and switch clauses cost four; `for` and `while` loops cost 32; bounded
    /// `loop` blocks cost 64.
    pub const fn statement_complexity(&self) -> usize {
        self.statement_complexity
    }

    /// Returns the total authored input bytes before normalization or linking.
    pub const fn source_bytes(&self) -> usize {
        self.source_bytes
    }

    /// Returns whether the fragment entry point calls or reaches Fret's clip coverage helper.
    pub const fn uses_fret_clip_coverage(&self) -> bool {
        self.uses_fret_clip_coverage
    }

    /// Returns a bit per four-byte word referenced by the shader or its annotations.
    /// Bit zero covers bytes zero through three. Dynamic accesses are conservative.
    pub const fn payload_words_referenced(&self) -> u16 {
        self.payload_words_referenced
    }
}

/// Failure to admit an authored shader or publish its compiled pipeline.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MaterialAdmissionError {
    /// Authored inputs exceed the byte budget.
    SourceTooLarge {
        /// Total input bytes.
        bytes: usize,
        /// Allowed input bytes.
        limit: usize,
    },
    /// The submitted source set exceeds the module budget.
    TooManyModules {
        /// Number of input modules.
        count: usize,
        /// Allowed module count.
        limit: usize,
    },
    /// Composition or static source parsing failed.
    ComposeFailed(ShaderComposeError),
    /// The shader lacks the selected entry point with the correct stage annotation.
    MissingEntryPoint {
        /// Required pipeline stage.
        stage: &'static str,
        /// Required entry point name.
        expected: String,
    },
    /// Authored source declares a binding in Fret's reserved group zero.
    ForbiddenGroupZeroDeclaration {
        /// Binding index declared in group zero.
        binding: u32,
    },
    /// The glyph atlas is owned exclusively by the renderer.
    ForbiddenGlyphAtlasDeclaration {
        /// Authored binding index in group one.
        binding: u32,
    },
    /// The backdrop capture group is owned exclusively by the renderer.
    ForbiddenBackdropGroupDeclaration {
        /// Authored binding index in group one.
        binding: u32,
    },
    /// The shader or its supplied layouts exceed the highest permitted bind group.
    BindGroupOutOfRange {
        /// Material bind group index outside the supported range.
        group: u32,
        /// Highest allowed material bind group index.
        max_group: u32,
    },
    /// A material-owned group exceeds its binding budget.
    TooManyBindingsInGroup {
        /// Group that exceeded the budget.
        group: u32,
        /// Observed binding count in the group.
        count: u32,
        /// Allowed bindings per group.
        limit: u32,
    },
    /// Multiple authored declarations use the same binding location.
    DuplicateBinding {
        /// Group that contains the duplicate binding.
        group: u32,
        /// Repeated binding index.
        binding: u32,
    },
    /// The shader exceeds the total budget for a resource kind.
    ResourceBudgetExceeded {
        /// Kind of resource that exceeded the budget.
        resource: &'static str,
        /// Observed number of bindings for this kind.
        count: u32,
        /// Allowed number of bindings for this kind.
        limit: u32,
    },
    /// A resource array is not permitted by the host.
    BindingArraysDisallowed,
    /// A shader extension is unknown or disabled by the host.
    ExtensionDisallowed(String),
    /// A managed glyph shader refers to an identifier reserved by the renderer.
    ReservedGlyphIdentifier(String),
    /// The shader declares a storage texture without host permission.
    StorageTexturesDisallowed,
    /// The shader declares a writable storage buffer without host permission.
    ReadWriteStorageDisallowed,
    /// The shader uses an atomic type or operation without host permission.
    AtomicsDisallowed,
    /// The shader exceeds the static statement and expression complexity budget.
    ComplexityBudgetExceeded {
        /// Observed complexity score.
        score: usize,
        /// Maximum allowed score.
        limit: usize,
    },
    /// The shader contains a `loop` block without an exiting `break`, `return`, or `discard`.
    UnboundedLoop,
    /// An access or annotation lies outside the permitted instance payload.
    PayloadOutOfRange {
        /// Exclusive byte end of the access, saturated when unrepresentable.
        accessed_bytes: usize,
        /// Maximum permitted payload byte extent.
        limit: usize,
    },
    /// The supplied pipeline or host uniform layout does not match the reflected shader layout.
    LayoutMismatch {
        /// Digest of the shader whose reflected layout must be satisfied.
        expected_digest: [u8; 32],
        /// Description of the incompatible layout.
        detail: String,
    },
    /// The backend rejected the candidate shader or pipeline.
    CompilationFailed(String),
}

impl fmt::Display for MaterialAdmissionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::SourceTooLarge { bytes, limit } => {
                write!(
                    formatter,
                    "material source has {bytes} bytes, limit is {limit}"
                )
            }
            Self::TooManyModules { count, limit } => {
                write!(
                    formatter,
                    "material has {count} source modules, limit is {limit}"
                )
            }
            Self::ComposeFailed(error) => fmt::Display::fmt(error, formatter),
            Self::MissingEntryPoint { stage, expected } => {
                write!(formatter, "missing material {stage} entry point {expected}")
            }
            Self::ForbiddenGroupZeroDeclaration { binding } => {
                write!(
                    formatter,
                    "material binding {binding} uses reserved group 0"
                )
            }
            Self::ForbiddenGlyphAtlasDeclaration { binding } => write!(
                formatter,
                "material binding {binding} uses reserved glyph atlas group 1"
            ),
            Self::ForbiddenBackdropGroupDeclaration { binding } => write!(
                formatter,
                "material binding {binding} uses reserved backdrop group 1"
            ),
            Self::BindGroupOutOfRange { group, max_group } => {
                write!(formatter, "material bind group {group} exceeds {max_group}")
            }
            Self::TooManyBindingsInGroup {
                group,
                count,
                limit,
            } => write!(
                formatter,
                "material group {group} has {count} bindings, limit is {limit}"
            ),
            Self::DuplicateBinding { group, binding } => {
                write!(
                    formatter,
                    "duplicate material group {group} binding {binding}"
                )
            }
            Self::ResourceBudgetExceeded {
                resource,
                count,
                limit,
            } => write!(
                formatter,
                "material has {count} {resource} bindings, limit is {limit}"
            ),
            Self::BindingArraysDisallowed => {
                formatter.write_str("material binding arrays are disabled")
            }
            Self::ExtensionDisallowed(name) => {
                write!(formatter, "material extension {name} is not allowed")
            }
            Self::ReservedGlyphIdentifier(name) => write!(
                formatter,
                "glyph identifier {name} is reserved by the renderer"
            ),
            Self::StorageTexturesDisallowed => {
                formatter.write_str("material storage textures are disabled")
            }
            Self::ReadWriteStorageDisallowed => {
                formatter.write_str("writable material storage buffers are disabled")
            }
            Self::AtomicsDisallowed => formatter.write_str("material atomics are disabled"),
            Self::ComplexityBudgetExceeded { score, limit } => {
                write!(
                    formatter,
                    "material complexity is {score}, limit is {limit}"
                )
            }
            Self::UnboundedLoop => {
                formatter.write_str("material contains an unbounded loop without break or return")
            }
            Self::PayloadOutOfRange {
                accessed_bytes,
                limit,
            } => write!(
                formatter,
                "material references {accessed_bytes} payload bytes, limit is {limit}"
            ),
            Self::LayoutMismatch {
                expected_digest,
                detail,
            } => write!(
                formatter,
                "material shader {} has an incompatible layout: {detail}",
                MaterialShaderDigest(*expected_digest)
            ),
            Self::CompilationFailed(detail) => {
                write!(formatter, "material compilation failed: {detail}")
            }
        }
    }
}

impl std::error::Error for MaterialAdmissionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::ComposeFailed(error) => Some(error),
            _ => None,
        }
    }
}

impl From<ShaderComposeError> for MaterialAdmissionError {
    fn from(error: ShaderComposeError) -> Self {
        Self::ComposeFailed(error)
    }
}

/// Reports the outcome of a material update and the live generation for its target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterialAdmissionReceipt {
    material_name: String,
    digest: MaterialShaderDigest,
    generation: u64,
    extra_bind_group_count: u32,
    statement_complexity: usize,
    error: Option<Box<MaterialAdmissionError>>,
}

impl MaterialAdmissionReceipt {
    /// Records the publication of a compiled and validated shader.
    pub fn accepted(name: &str, generation: u64, reflection: &MaterialShaderReflection) -> Self {
        Self::new(name, generation, Some(reflection), None)
    }

    /// Records a rejected update and the target generation still available for drawing.
    pub fn rejected(
        name: &str,
        retained_generation: Option<u64>,
        reflection: Option<&MaterialShaderReflection>,
        error: MaterialAdmissionError,
    ) -> Self {
        Self::new(
            name,
            retained_generation.unwrap_or(0),
            reflection,
            Some(error),
        )
    }

    fn new(
        name: &str,
        generation: u64,
        reflection: Option<&MaterialShaderReflection>,
        error: Option<MaterialAdmissionError>,
    ) -> Self {
        Self {
            material_name: name.into(),
            digest: reflection.map_or(
                MaterialShaderDigest([0; 32]),
                MaterialShaderReflection::digest,
            ),
            generation,
            extra_bind_group_count: reflection
                .map_or(0, MaterialShaderReflection::extra_bind_group_count),
            statement_complexity: reflection
                .map_or(0, MaterialShaderReflection::statement_complexity),
            error: error.map(Box::new),
        }
    }

    /// Returns the requested material name.
    pub fn material_name(&self) -> &str {
        &self.material_name
    }

    /// Returns the candidate's digest, or all zeros when no reflection is available.
    pub const fn digest(&self) -> MaterialShaderDigest {
        self.digest
    }

    /// Returns the published or retained target generation, or zero when absent.
    pub const fn generation(&self) -> u64 {
        self.generation
    }

    /// Returns whether the candidate was installed.
    pub const fn admitted(&self) -> bool {
        self.error.is_none()
    }

    /// Returns the target generation preserved by a rejected update, if any.
    pub fn retained_previous_generation(&self) -> Option<u64> {
        (!self.admitted() && self.generation != 0).then_some(self.generation)
    }

    /// Returns the candidate's required layout span, or zero before successful reflection.
    pub const fn extra_bind_group_count(&self) -> u32 {
        self.extra_bind_group_count
    }

    /// Returns the candidate's static score, or zero before successful reflection.
    pub const fn statement_complexity(&self) -> usize {
        self.statement_complexity
    }

    /// Returns the cause of a rejected update.
    pub fn error(&self) -> Option<&MaterialAdmissionError> {
        self.error.as_deref()
    }
}
