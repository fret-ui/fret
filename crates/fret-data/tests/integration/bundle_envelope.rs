#![deny(clippy::indexing_slicing)]

use fret_data::runtime::{BundleError, FretBundle};
use fret_loader::{DOMAIN_ED25519, LoadError, MountProfile, SectionKind};

use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_loader::{
    DOMAIN_CONTENT, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, SafeBytes, blake3_128_domain,
};

const APP: &str =
    "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n";
const COMPONENT: &str =
    "@fret(1)\nexport component App(active: Bool = true) {\n    text(active ? \"λ\" : \"\")\n}\n";

fn build_app(source: &str) -> Result<Vec<u8>, BundleError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", APP);
    fs.insert_text("src/main.fret", source);
    let compiled = fret_compiler::compile_package(&fs, "", None, &CompileOptions::default());
    compiled
        .fretb
        .ok_or(BundleError::Compile(compiled.diagnostics))
}

fn reseal(bytes: &mut [u8]) -> Result<(), LoadError> {
    let total = SafeBytes::new(bytes).u32_le(12).ok_or(INVALID)? as usize;
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        bytes.get(..FRETB_DIGEST_OFFSET).ok_or(INVALID)?,
        bytes.get(FRETB_HEADER_LEN..total).ok_or(INVALID)?,
    );
    bytes
        .get_mut(FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN)
        .ok_or(INVALID)?
        .copy_from_slice(&digest);
    Ok(())
}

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
                && message.get(16..) == bytes.get(..FRETB_HEADER_LEN)
                && sig == &signature
        })?;
    assert!(bundle.header().signature_verified);
    Ok(())
}

#[test]
fn legacy_wire_payload_keeps_its_binding() -> Result<(), BundleError> {
    let mut bytes = build_app(
        r#"@fret(1)
component Leaf() { col { slot item(data: 42) } }
export component App() { Leaf() { fill item(value) { text(f"{value}", key: "wire") } } }"#,
    )?;
    let profile = MountProfile::default();
    let image = FretBundle::from_fretb(&bytes, &profile)?;
    assert_eq!(
        image.header().abi_contract.required_features & fret_loader::ABI_FEAT_WIRED_SLOT,
        0
    );
    let wire = (0..bytes.len() as u32)
        .find(|&id| image.string(id) == Some("wire"))
        .ok_or(INVALID)?;
    let record = bytes
        .windows(20)
        .position(|header| {
            let header = SafeBytes::new(header);
            header.u16_le(0) == Some(fret_loader::RomRecordTag::SlotHeadArg as u16)
                && header.u16_le(2) == Some(1)
                && header.u32_le(8).and_then(|id| image.string(id)) == Some("data")
                && header.u16_le(18) == Some(0)
        })
        .ok_or(INVALID)?;
    bytes
        .get_mut(record + 8..record + 12)
        .ok_or(INVALID)?
        .copy_from_slice(&wire.to_le_bytes());
    reseal(&mut bytes)?;
    let legacy = FretBundle::from_fretb(&bytes, &profile)?;
    let mut tree = fret_core::UiTree::new();
    let mount = legacy.mount(
        "App",
        &mut tree,
        &mut fret_data::DataStore::new(),
        Default::default(),
    )?;
    let text = tree.find_by_key(mount.root(), "wire").ok_or(INVALID)?;
    assert_eq!(tree.text_content(text).ok_or(INVALID)?.as_str(), "42");
    Ok(())
}
