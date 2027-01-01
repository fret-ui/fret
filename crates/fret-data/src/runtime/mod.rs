//! Verified ABI v1 bundles and retained, hostless mounting.

mod bundle;
pub(crate) mod mount;
mod vm;

pub use bundle::{
    BundleError, CustomWireEndpoint, EntryParameterError, FontAssetRef, FretBundle, ModArchive,
    MountLimitResource,
};
pub use fret_core::behaviors::PortalSpec;

/// Binary envelope contract for hosts that cache images before mounting.
pub mod envelope {
    pub use fret_loader::{
        AbiContract, BundleRole, DOMAIN_CONTENT, DOMAIN_PKGID, FRETB_ABI_CONTRACT_OFFSET,
        FRETB_DIGEST_OFFSET, FRETB_ED25519_MSG_LEN, FRETB_HEADER_LEN, LoadError, MountProfile,
        blake3_128_domain, current_abi_fingerprint, verify_fretb_envelope,
        verify_fretb_envelope_for_role,
    };
}

pub use fret_loader::schema::{AnchorPlacementKeyword, controller_keywords};
pub(crate) use mount::ExternType;
pub use mount::{
    AnchorPlacementOverrides, BundleAction, BundleEntryPort, BundleExtern, BundleMaterialBinding,
    BundleMountOptions, DEFAULT_MAX_MOUNT_NODES, HostThemePatch, LowerFault, LowerFaultKind,
    MAX_CONFIGURABLE_MOUNT_NODES, ModMount, MountedBundle, UnseededExtern, VirtualViewportSummary,
};
pub(crate) use vm::is_portable_length;

static NULL_VALUE: crate::UiValue = crate::UiValue::Null;

const VIEW_HUD_SCALE: (u16, u16) = (0, 6);

/// Resolves the reserved `$view` and `$env` token schemas as typed VM inputs.
fn builtin_token_input(
    env: Option<crate::SurfaceEnvironment>,
    density: vm::UnitScale,
    schema: u16,
    slot: u16,
    rtl: bool,
    reduced_motion: bool,
) -> Option<vm::Input<'static>> {
    if (schema, slot) == VIEW_HUD_SCALE {
        return Some(vm::Input::Bits(f64::from(density.dp).to_bits()));
    }
    let bits = crate::environment::builtin_token(env, schema, slot, rtl, reduced_motion);
    if (schema, slot) == (1, 7) {
        // The v1 verifier pins this input to String?. The compiler projects
        // the transport value back into the nominal enum at the load site.
        return Some(match bits {
            Some(variant) => {
                vm::Input::Text(fret_loader::schema::COLOR_SCHEME_CASES.get(variant as usize)?)
            }
            None => vm::Input::Ui(&NULL_VALUE),
        });
    }
    bits.map(vm::Input::Bits)
}

/// Controller contracts and endpoint identities shared by host and compiler.
pub use fret_loader::{ControllerProtocol, ProtocolRole, WireEdgeKind, WireEndpoint};
