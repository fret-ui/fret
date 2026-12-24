#![deny(clippy::indexing_slicing)]

use fret_data::runtime::{BundleError, FretBundle};
use fret_loader::{DOMAIN_ED25519, LoadError, MountProfile, SectionKind};

#[path = "../../src/runtime/bundle/tests/fixtures.rs"]
mod fixtures;
use fixtures::{COMPONENT, build_app, reseal};

const INVALID: LoadError = LoadError::InvalidHeaderOrDigest;

#[test]
fn verified_envelope_still_requires_the_canonical_bus_and_string_index() -> Result<(), BundleError>
{
    let profile = MountProfile::default();
    let mut bytes = build_app(COMPONENT)?;
    let bundle = FretBundle::from_fretb(&bytes, &profile)?;
    let offset = bundle
        .section_entry(SectionKind::StringAndSymPool)
        .ok_or(INVALID)?
        .byte_offset as usize;
    let first_index = bytes.get_mut(offset + 32).ok_or(INVALID)?;
    *first_index ^= 1;
    reseal(&mut bytes)?;
    assert!(matches!(
        FretBundle::from_fretb(&bytes, &profile),
        Err(BundleError::Load(LoadError::InvalidHeaderOrDigest))
    ));

    let mut bytes = build_app(COMPONENT)?;
    *bytes.get_mut(16).ok_or(INVALID)? ^= 1;
    reseal(&mut bytes)?;
    assert!(matches!(
        FretBundle::from_fretb(&bytes, &profile),
        Err(BundleError::Load(LoadError::BindingOrVersionMismatch))
    ));
    Ok(())
}

#[test]
fn signed_bundles_use_the_injected_verifier() -> Result<(), BundleError> {
    let mut bytes = build_app(COMPONENT)?;
    *bytes.get_mut(9).ok_or(INVALID)? |= 1;
    reseal(&mut bytes)?;
    let signature = [7; 64];
    bytes.extend_from_slice(&signature);

    let profile = MountProfile::default();
    assert!(matches!(
        FretBundle::from_fretb(&bytes, &profile),
        Err(BundleError::Load(LoadError::SignatureRequiredOrInvalid))
    ));
    let bundle =
        FretBundle::from_fretb_with_signature_verifier(&bytes, &profile, |message, sig| {
            message.starts_with(DOMAIN_ED25519)
                && message.get(16..) == bytes.get(..64)
                && sig == &signature
        })?;
    assert!(bundle.header().signature_verified);
    Ok(())
}
