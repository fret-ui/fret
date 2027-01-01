//! Local cache identity for compiler and runtime builds.
use std::sync::OnceLock;

use crate::{blake3::Blake3Hasher, container::*, schema::*, wire::*};

/// Domain separator for the ABI compatibility digest.
pub const DOMAIN_ABI_FINGERPRINT: &[u8; 16] = b"fretb-v1-abi-fp\0";
/// Bump for changes to instruction semantics outside the tabulated ISA.
pub const VM_ISA_VERSION: u32 = 1;
/// Bump for non-tabular compatibility changes, including choreography and verifier rules.
pub const ABI_SEMANTIC_VERSION: u32 = 1;

// Emit the compatibility table from the actual declarations. Wire lengths are
// always encoded as u32, even on a 64-bit host. Floats retain their exact bits.
macro_rules! abi_constants {
    ($table:ident; $($(#[$attr:meta])* $vis:vis const $name:ident: $ty:ident = $value:expr;)+) => {
        $($(#[$attr])* $vis const $name: $ty = $value;)+
        pub(crate) const $table: &[u32] = &[$(crate::fingerprint::abi_constants!(@word $ty $name),)+];
    };
    (@word f32 $name:ident) => { $name.to_bits() };
    (@word $ty:ident $name:ident) => { $name as u32 };
}
pub(crate) use abi_constants;

// New variants must also be included in the fingerprint. The exhaustive match
// is checked at compile time and the table records the actual wire values.
macro_rules! tags {
    ($kind:ident: $($variant:ident),+ $(,)?) => {{
        const _: fn($kind) = |value| match value { $($kind::$variant => (),)+ };
        &[$($kind::$variant as u32,)+]
    }};
}

/// Local build and PSO cache key. Distribution compatibility uses AbiContract.
pub fn current_abi_fingerprint() -> [u8; 16] {
    static ABI: OnceLock<[u8; 16]> = OnceLock::new();
    *ABI.get_or_init(|| Inputs::current().fingerprint())
}

type Digest = [u8; 32];

fn words(hash: &mut Blake3Hasher, table: &[u32]) {
    hash.update(&(table.len() as u32).to_le_bytes());
    for value in table {
        hash.update(&value.to_le_bytes());
    }
}

fn tables(groups: &[&[u32]]) -> Digest {
    let mut hash = Blake3Hasher::new();
    for table in groups {
        words(&mut hash, table);
    }
    hash.finalize()
}

#[derive(Clone, Copy)]
struct Inputs {
    isa: u32,
    semantic: u32,
    container: Digest,
    vm: Digest,
    types: Digest,
    wire: Digest,
    rom: Digest,
    host_bus: Digest,
    state_scope: Digest,
    theme_patch: Digest,
    ink_text: Digest,
    schema: Digest,
}

impl Inputs {
    fn current() -> Self {
        use crate::{
            DagOwnerKind, EntryPortKind, NominalTypeKind, RomInkSentinel, ThemePatchValueKind,
        };
        Self {
            isa: VM_ISA_VERSION,
            semantic: ABI_SEMANTIC_VERSION,
            container: container_digest(),
            vm: tables(&[
                crate::expr_dag::VM_CONSTANTS,
                tags!(DagOwnerKind: AppComponent, AppSkin, ModOverride, ModSkin),
            ]),
            types: tables(&[
                crate::type_table::TYPE_CONSTANTS,
                &std::array::from_fn::<_, { crate::BUILTIN_TYPE_LIMIT as usize }, _>(|index| {
                    u32::from(crate::builtin_coarse_ty(index as u16).unwrap_or(u8::MAX))
                }),
                tags!(NominalTypeKind: Struct, Tuple, Enum, List, KeyedTable),
            ]),
            wire: tables(&[
                WIRE_CONSTANTS,
                tags!(WireEdgeKind: PairedRole, DelegatedTrigger, RouteForward, KitMultiRole),
                &[
                    CANONICAL_CONTROLLER_COUNT as u32,
                    WireAttachment::ABSENT.controller_id() as u32,
                    WireAttachment::ABSENT.sub_role_id() as u32,
                ],
                &CONTROLLER_ROLE_COUNTS.map(u32::from),
            ]),
            rom: rom_digest(AnimProp::dot_key),
            host_bus: tables(&[
                crate::host_bus::HOST_BUS_CONSTANTS,
                tags!(EntryPortKind: CompParam, Event, Out),
            ]),
            state_scope: tables(&[crate::state_scope::STATE_SCOPE_CONSTANTS]),
            theme_patch: tables(&[
                crate::theme_patch::THEME_PATCH_CONSTANTS,
                tags!(ThemePatchValueKind: ConstScalar, StaticUserTokenRef, StaticInkSlot),
                &[crate::ThemeContextId::BASE.raw() as u32],
            ]),
            ink_text: tables(&[
                crate::ink_and_text::INK_CONSTANTS,
                crate::ink_and_text::TEXT_CONSTANTS,
                tags!(RomInkSentinel: Inherit, Transparent),
            ]),
            schema: schema_digest(
                MathIntrinsic::ALL,
                BuiltinProp::ALL,
                GridLanesDirKeyword::NAMES,
                QueryRoot::token_binding,
            ),
        }
    }

    fn fingerprint(self) -> [u8; 16] {
        let Self {
            isa,
            semantic,
            container,
            vm,
            types,
            wire,
            rom,
            host_bus,
            state_scope,
            theme_patch,
            ink_text,
            schema,
        } = self;
        let mut hash = Blake3Hasher::new();
        hash.update(DOMAIN_ABI_FINGERPRINT);
        hash.update(&isa.to_le_bytes());
        hash.update(&semantic.to_le_bytes());
        for digest in [
            container,
            vm,
            types,
            wire,
            rom,
            host_bus,
            state_scope,
            theme_patch,
            ink_text,
            schema,
        ] {
            hash.update(&digest);
        }
        let mut fingerprint = [0; 16];
        fingerprint.copy_from_slice(hash.finalize().split_at(16).0);
        fingerprint
    }
}

fn container_digest() -> Digest {
    let mut hash = Blake3Hasher::new();
    hash.update(&FRETB_MAGIC);
    hash.update(&FRETPAK_MAGIC);
    for domain in [
        DOMAIN_CONTENT,
        DOMAIN_ED25519,
        DOMAIN_HOSTABI,
        DOMAIN_FRETPAK,
        crate::DOMAIN_PKGID,
    ] {
        hash.update(domain);
    }
    words(
        &mut hash,
        &[
            FRETB_HEADER_LEN as u32,
            FRETB_ABI_CONTRACT_OFFSET as u32,
            FRETB_DIGEST_OFFSET as u32,
            FRETB_ED25519_MSG_LEN as u32,
            FRETB_SIGNATURE_LEN as u32,
            FRETB_FLAG_SIGNATURE as u32,
            FRETB_FLAG_HDR as u32,
            FRETPAK_HEADER_LEN as u32,
            FRETPAK_ENTRY_LEN as u32,
            MAX_FRETPAK_ENTRIES as u32,
            EXPECTED_SECTION_VERSION as u32,
            SECTION_ENTRY_LEN as u32,
            STATIC_ADMISSION_LEN as u32,
            MAX_SECTIONS as u32,
            CALC_POOL_INDEX_MASK,
            ASSET_TABLE_FLAG_FACE_INDICES,
            MAX_TTC_FONTS,
        ],
    );
    hash.update(&AbiContract::with_features(SUPPORTED_ABI_FEATURES).to_le_bytes());
    for value in [
        REQUIRED_APP_SECTIONS,
        REQUIRED_MOD_SECTIONS,
        ABI_FEAT_HDR_COLOR,
        ABI_FEAT_CONTROLLER_WIRE_TABLE,
        ABI_FEAT_STATE_SCOPE_TABLE,
        ABI_FEAT_THEME_PATCH_TABLE,
        ABI_FEAT_CUSTOM_WIRE_PROTOCOLS,
        ABI_FEAT_SPLIT_LAYOUT_CAPS,
        ABI_FEAT_BOUNDED_LOOKUP_OP,
        ABI_FEAT_HAS_SLOT_OP,
        ABI_FEAT_ABSOLUTE_LINE_HEIGHT,
        ABI_FEAT_GUARDED_FILL,
        ABI_FEAT_WIRED_SLOT,
        ABI_FEAT_SIBLING_WATCH,
    ] {
        hash.update(&value.to_le_bytes());
    }
    words(&mut hash, tags!(BundleRole: App, Mod));
    for &kind in SectionKind::ALL {
        hash.update(&(kind as u16).to_le_bytes());
    }
    hash.finalize()
}

fn rom_digest(dot_key: impl Fn(AnimProp) -> &'static [u8]) -> Digest {
    use crate::{PseudoStateMask, RomCornerRadiusMode, RomRecordTag};
    let mut hash = Blake3Hasher::new();
    words(&mut hash, crate::rom_abi::ROM_CONSTANTS);
    words(&mut hash, PseudoStateMask::ABI_BITS);
    words(
        &mut hash,
        tags!(RomCornerRadiusMode: Explicit, Concentric, ParentRadius),
    );
    words(
        &mut hash,
        &[
            crate::MAX_SKIN_LUT_VARIANTS as u32,
            crate::MAX_SKIN_LUT_ENTRIES as u32,
        ],
    );
    hash.update(&(RomRecordTag::ALL.len() as u32).to_le_bytes());
    for tag in RomRecordTag::ALL {
        hash.update(&tag.to_le_bytes());
    }
    names(&mut hash, &SIMPLE_CURVES);
    names(&mut hash, &[CUBIC_BEZIER, SPRING, STEPS]);
    names(&mut hash, &STEP_EDGES);
    hash.update(&(AnimProp::ALL.len() as u32).to_le_bytes());
    for &channel in AnimProp::ALL {
        text(&mut hash, channel.as_str());
        bytes(&mut hash, dot_key(channel));
        hash.update(&channel.mod_cap().to_le_bytes());
    }
    hash.finalize()
}

fn bytes(hash: &mut Blake3Hasher, value: &[u8]) {
    hash.update(&(value.len() as u32).to_le_bytes());
    hash.update(value);
}

fn text(hash: &mut Blake3Hasher, name: &str) {
    bytes(hash, name.as_bytes());
}

fn names(hash: &mut Blake3Hasher, values: &[&str]) {
    hash.update(&(values.len() as u32).to_le_bytes());
    for value in values {
        text(hash, value);
    }
}

fn schema_digest(
    math: &[MathIntrinsic],
    props: &[BuiltinProp],
    grid_lanes_dir: &[&str],
    token_binding: impl Fn(QueryRoot) -> Option<u16>,
) -> Digest {
    use scroll_bounce_record as bounce;
    let mut hash = Blake3Hasher::new();
    for cap in [
        CAP_PLACEMENT,
        CAP_BOX_LAYOUT,
        CAP_LAYOUT_SHARED,
        CAP_LAYOUT,
        CAP_PAINT,
        CAP_COMPOSITE,
        CAP_TYPOGRAPHY,
        CAP_TRANSFORM,
        CAP_MOTION,
        CAP_A11Y,
        CAP_HIT,
        CAP_SURFACE,
        CAP_CONTROL,
        MOD_ALLOWED_CAPS,
    ] {
        hash.update(&cap.to_le_bytes());
    }
    hash.update(&(math.len() as u32).to_le_bytes());
    for &MathIntrinsic {
        name,
        mode,
        signature,
    } in math
    {
        text(&mut hash, name);
        hash.update(&mode.to_le_bytes());
        hash.update(&[signature as u8]);
        hash.update(&(signature.arity() as u32).to_le_bytes());
        hash.update(&(signature.input_types().len() as u32).to_le_bytes());
        for ty in signature.input_types() {
            hash.update(&ty.to_le_bytes());
        }
        hash.update(&signature.return_type().to_le_bytes());
    }
    hash.update(&(props.len() as u32).to_le_bytes());
    for &prop in props {
        text(&mut hash, prop.as_str());
        text(&mut hash, prop.domain_name());
        hash.update(&prop.root_caps().to_le_bytes());
        hash.update(&prop.mod_caps().to_le_bytes());
        hash.update(&[
            prop.domain() as u8,
            prop.is_common() as u8,
            prop.nullable() as u8,
            prop.source_nullable() as u8,
            prop.allows_scroll_progress() as u8,
            prop.is_mod_allowed() as u8,
            prop.is_presentation_only() as u8,
        ]);
        hash.update(&prop.abi_type().unwrap_or(u16::MAX).to_le_bytes());
        for fields in [prop.record_fields(), prop.source_fields()] {
            let fields = fields.unwrap_or_default();
            hash.update(&(fields.len() as u32).to_le_bytes());
            for &(field, ty) in fields {
                text(&mut hash, field);
                hash.update(&ty.to_le_bytes());
            }
        }
    }
    for table in [
        AuthoringSchema::ELEMENT_PROPERTIES,
        BUILTIN_PROPERTY_KEYWORDS,
        CONTROLLER_KEYWORDS,
        PRELUDE_ENUMS,
        // Grid direction shares the authored property `dir` with flow. Track
        // repetition is a constructor argument, not a property or directive.
        &[
            ("grid_lanes.dir", grid_lanes_dir),
            ("repeat", AutoRepeatKeyword::NAMES),
        ],
    ] {
        hash.update(&(table.len() as u32).to_le_bytes());
        for &(name, cases) in table {
            text(&mut hash, name);
            names(&mut hash, cases);
        }
    }
    // Include directive-only domains (including animation), inline keywords
    // and aliases without incorporating documentation or examples.
    for (name, signature, opcode) in AuthoringSchema::LOOKUP_INTRINSICS {
        hash.update(name.as_bytes());
        hash.update(signature.as_bytes());
        hash.update(&[*opcode]);
    }
    let domains = AuthoringSchema::DIRECTIVE_SCHEMAS
        .iter()
        .flat_map(|directive| {
            directive
                .arguments
                .iter()
                .filter(|arg| !arg.keywords.is_empty() || !arg.aliases.is_empty())
                .map(|arg| (directive.name, arg))
        });
    hash.update(&(domains.clone().count() as u32).to_le_bytes());
    for (directive, arg) in domains {
        text(&mut hash, directive);
        text(&mut hash, arg.name);
        names(&mut hash, arg.keywords);
        names(&mut hash, arg.aliases);
        hash.update(&[arg.keyword_list as u8]);
    }
    hash.update(&(AnchorSizeKeyword::ALL.len() as u32).to_le_bytes());
    for size in AnchorSizeKeyword::ALL {
        hash.update(&size.flags().to_le_bytes());
    }
    hash.update(&(BuiltinProp::TEXT_STYLE_FIELDS.len() as u32).to_le_bytes());
    for prop in BuiltinProp::TEXT_STYLE_FIELDS {
        text(&mut hash, prop.as_str());
    }
    hash.update(&(QueryRoot::ALL.len() as u32).to_le_bytes());
    for root in QueryRoot::ALL {
        text(&mut hash, root.prefix());
        let binding = token_binding(root);
        hash.update(&[binding.is_some() as u8]);
        hash.update(&binding.unwrap_or_default().to_le_bytes());
    }
    hash.update(&(AuthoringSchema::QUERY_FIELDS.len() as u32).to_le_bytes());
    for field in AuthoringSchema::QUERY_FIELDS {
        text(&mut hash, field.root.prefix());
        text(&mut hash, field.name);
        hash.update(&field.slot.to_le_bytes());
        hash.update(&field.type_id.to_le_bytes());
        for axis in ContainerAxisKeyword::ALL {
            hash.update(&[axis.covers(*field) as u8]);
        }
    }
    for fields in [
        AuthoringSchema::COMMON_PROPERTIES,
        BuiltinProp::ELEMENT_ONLY_NAMES,
        BuiltinProp::STYLE_EXTRA_NAMES,
        AuthoringSchema::STYLE_PROPERTIES,
        insets_record::ALL_FIELDS,
        text_shadow_record::FIELDS_4,
        text_shadow_record::FIELDS,
        split_scope_record::FIELDS,
        border_edge_record::FIELDS,
        rich_span_fields::STYLE_KEYS,
    ] {
        names(&mut hash, fields);
    }
    // Runtime projections use these ordinals independently of record_fields().
    macro_rules! slots {
        ($module:ident: $($slot:ident),+) => {
            words(&mut hash, &[$($module::$slot as u32),+]);
        };
    }
    slots!(insets_record: BOTTOM, END, START, TOP);
    slots!(text_shadow_record: BLUR_4, COLOR_4, X_4, Y_4, COLOR_3, X_3, Y_3);
    slots!(split_scope_record: LEAF_MIN, MAX_SPLIT, MIN_FIELD, MIN_SPLIT, RATIO, CANONICAL_LEN);
    slots!(border_edge_record: COLOR, STYLE, WIDTH, CANONICAL_LEN);
    slots!(rich_span_fields: COLOR, FONT_FAMILY, FONT_NUMERIC, FONT_SIZE, FONT_STYLE,
           FONT_WEIGHT, LANG, LETTER_SPACING, CANONICAL_LEN);
    hash.update(&[bounce::MAX_OVERSCROLL_DOMAIN as u8]);
    for bounds in [
        bounce::MAX_OVERSCROLL,
        bounce::RESISTANCE,
        bounce::RESPONSE,
        bounce::DAMPING,
    ] {
        hash.update(&bounds.start().to_le_bytes());
        hash.update(&bounds.end().to_le_bytes());
    }
    hash.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deterministic_without_build_inputs() {
        assert!(
            !std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("build.rs")
                .exists()
        );
        let fp = current_abi_fingerprint();
        assert_ne!(fp, [0; 16]);
        assert_eq!(fp, current_abi_fingerprint());
        assert_eq!(fp, Inputs::current().fingerprint());
        assert_ne!(
            Inputs::current().schema,
            schema_digest(
                MathIntrinsic::ALL,
                &[BuiltinProp::Color],
                GridLanesDirKeyword::NAMES,
                QueryRoot::token_binding
            )
        );
    }

    #[test]
    fn grid_lanes_direction_keywords_affect_fingerprint() {
        let mut inputs = Inputs::current();
        let mut changed = GridLanesDirKeyword::NAMES.to_vec();
        changed.swap(0, 1);
        inputs.schema = schema_digest(
            MathIntrinsic::ALL,
            BuiltinProp::ALL,
            &changed,
            QueryRoot::token_binding,
        );
        assert_ne!(inputs.fingerprint(), current_abi_fingerprint());
    }

    #[test]
    fn every_math_intrinsic_affects_fingerprint() {
        let mut inputs = Inputs::current();
        for (i, &entry) in MathIntrinsic::ALL.iter().enumerate() {
            assert_eq!(MathIntrinsic::by_name(entry.name), Some(entry));
            assert_eq!(MathIntrinsic::by_mode(entry.mode), Some(entry));
            let signature = if entry.signature == MathSignature::NumericToNumber {
                MathSignature::NumericPairToNumber
            } else {
                MathSignature::NumericToNumber
            };
            for replacement in [
                MathIntrinsic {
                    name: "changed",
                    ..entry
                },
                MathIntrinsic {
                    mode: u16::MAX,
                    ..entry
                },
                MathIntrinsic { signature, ..entry },
            ] {
                let changed: Vec<_> = MathIntrinsic::ALL
                    .iter()
                    .enumerate()
                    .map(
                        |(index, &original)| {
                            if index == i { replacement } else { original }
                        },
                    )
                    .collect();
                inputs.schema = schema_digest(
                    &changed,
                    BuiltinProp::ALL,
                    GridLanesDirKeyword::NAMES,
                    QueryRoot::token_binding,
                );
                assert_ne!(
                    inputs.fingerprint(),
                    current_abi_fingerprint(),
                    "{replacement:?}"
                );
            }
        }
    }

    #[test]
    fn every_animation_dot_key_affects_fingerprint() {
        let mut inputs = Inputs::current();
        for &changed in AnimProp::ALL {
            inputs.rom = rom_digest(|prop| {
                if prop == changed {
                    prop.as_str().as_bytes()
                } else {
                    prop.dot_key()
                }
            });
            assert_ne!(
                inputs.fingerprint(),
                current_abi_fingerprint(),
                "{changed:?}"
            );
        }
    }

    #[test]
    fn every_query_token_binding_affects_fingerprint() {
        let mut inputs = Inputs::current();
        for changed in QueryRoot::ALL {
            inputs.schema = schema_digest(
                MathIntrinsic::ALL,
                BuiltinProp::ALL,
                GridLanesDirKeyword::NAMES,
                |root| {
                    let binding = root.token_binding();
                    if root == changed {
                        Some(binding.map_or(0, |id| id ^ 1))
                    } else {
                        binding
                    }
                },
            );
            assert_ne!(
                inputs.fingerprint(),
                current_abi_fingerprint(),
                "{changed:?}"
            );
        }
    }

    macro_rules! perturb {
        ($($field:ident),+) => {$(
            #[test]
            fn $field() {
                let mut inputs = Inputs::current();
                inputs.$field[0] ^= 1;
                assert_ne!(inputs.fingerprint(), current_abi_fingerprint());
            }
        )+};
    }
    perturb!(
        container,
        vm,
        types,
        wire,
        rom,
        host_bus,
        state_scope,
        theme_patch,
        ink_text,
        schema
    );

    #[test]
    fn isa() {
        let mut inputs = Inputs::current();
        inputs.isa += 1;
        assert_ne!(inputs.fingerprint(), current_abi_fingerprint());
    }

    #[test]
    fn semantic() {
        let mut inputs = Inputs::current();
        inputs.semantic += 1;
        assert_ne!(inputs.fingerprint(), current_abi_fingerprint());
    }
}
