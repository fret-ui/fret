use super::{BundleError, INVALID};
use fret_compiler::{CompileOptions, MemoryPackageFs};
use fret_loader::{DOMAIN_CONTENT, FRETB_HEADER_LEN, LoadError, SafeBytes, blake3_128_domain};

pub(super) const APP: &str =
    "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n";
pub(super) const COMPONENT: &str =
    "@fret(1)\nexport component App(active: Bool = true) {\n    text(active ? \"λ\" : \"\")\n}\n";
pub(super) fn build_app(source: &str) -> Result<Vec<u8>, BundleError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("fret.toml", APP);
    fs.insert_text("src/main.fret", source);
    let compiled = fret_compiler::compile_package(&fs, "", None, &CompileOptions::default());
    compiled
        .fretb
        .ok_or(BundleError::Compile(compiled.diagnostics))
}

pub(super) fn reseal(bytes: &mut [u8]) -> Result<(), LoadError> {
    let total = SafeBytes(bytes).u32_le(12).ok_or(INVALID)? as usize;
    let digest = blake3_128_domain(
        DOMAIN_CONTENT,
        bytes.get(..48).ok_or(INVALID)?,
        bytes.get(FRETB_HEADER_LEN..total).ok_or(INVALID)?,
    );
    bytes
        .get_mut(48..64)
        .ok_or(INVALID)?
        .copy_from_slice(&digest);
    Ok(())
}
