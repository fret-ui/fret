//! Verified ABI v1 bundles and retained, hostless mounting.

mod bundle;
pub(crate) mod mount;
mod vm;

pub use bundle::{BundleError, EntryParameterError, FretBundle, ModArchive};
pub use fret_core::behaviors::PortalSpec;
pub(crate) use mount::ExternType;
pub use mount::{
    AnchorPlacementOverrides, BundleAction, BundleEntryPort, BundleExtern, BundleMaterialBinding,
    BundleMountOptions, ModMount, MountedBundle, UnseededExtern,
};
pub(crate) use vm::is_portable_length;

static NULL_VALUE: crate::UiValue = crate::UiValue::Null;

/// Resolves the reserved `$view` and `$env` token schemas as typed VM inputs.
fn builtin_token_input(
    env: Option<crate::SurfaceEnvironment>,
    schema: u16,
    slot: u16,
    rtl: bool,
    reduced_motion: bool,
) -> Option<vm::Input<'static>> {
    if (schema, slot) == (1, 7) {
        return Some(match env.and_then(|env| env.color_scheme) {
            Some(crate::ColorScheme::Light) => vm::Input::Text("light"),
            Some(crate::ColorScheme::Dark) => vm::Input::Text("dark"),
            None => vm::Input::Ui(&NULL_VALUE),
        });
    }
    Some(vm::Input::Bits(crate::environment::builtin_token(
        env,
        schema,
        slot,
        rtl,
        reduced_motion,
    )?))
}
