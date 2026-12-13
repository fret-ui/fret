use fret_loader::{SectionKind, blake3_128, blake3_128_domain, verify_fretb_envelope};

use crate::{CompileOptions, MemoryPackageFs, compile_package};

use super::{INVALID, LoadError};

#[test]
fn keyed_loop_preserves_v1_template_bytes_and_presentation_hash() -> Result<(), LoadError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'snapshot'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text(
        "main.fret",
        r#"@fret(1)
export struct Item { id: RowKey, label: String }
export component Screen(items: List<Item>) {
    column {
        for item in items key item.id {
            text(item.label, selectable: false)
        }
    }
}
"#,
    );
    let options = CompileOptions::default();
    let output = compile_package(&fs, "", None, &options);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let bytes = output.fretb.ok_or(INVALID)?;
    let (header, sections) = verify_fretb_envelope(
        &bytes,
        None,
        &options.mount_profile,
        blake3_128_domain,
        |_, _| false,
    )?;
    let rom = sections
        .iter()
        .flatten()
        .find(|entry| entry.kind == SectionKind::TemplateRom)
        .and_then(|entry| entry.slice(&bytes))
        .ok_or(INVALID)?;
    // Captured before freezing the v1 tags, including the loop source identity.
    assert_eq!(
        blake3_128(rom),
        [
            0x0d, 0x16, 0xe5, 0x7b, 0x35, 0xe4, 0xb0, 0xcc, 0x6d, 0xeb, 0xa6, 0xf4, 0x53, 0xec,
            0x10, 0x5b
        ]
    );
    assert_eq!(
        header.presentation_hash,
        [
            0xa1, 0xe4, 0xc4, 0xa5, 0x88, 0x49, 0xbc, 0x90, 0xb6, 0xde, 0x3c, 0xa8, 0x0c, 0xd6,
            0x7d, 0x3b
        ]
    );
    Ok(())
}
