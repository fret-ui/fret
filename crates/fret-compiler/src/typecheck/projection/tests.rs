use super::*;
use crate::{CompileOptions, MemoryPackageFs, catalog::PackageCatalogs, emit, linker};

#[test]
fn app_projection_preserves_the_frozen_host_section_and_entry_tables() -> Result<(), &'static str> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("app/fret.toml", "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[dependencies]\nwidgets = { path = '../widgets' }\n");
    fs.insert_text("widgets/fret.toml", "[package]\nname = 'widgets'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/library.fret'\n[assets]\ninclude = ['assets/*.png']\n");
    fs.insert_text(
        "app/src/main.fret",
        r#"@fret(1)
export { Panel as Sidebar, Empty } from "widgets"
extern readonly active: Bool
action save()
export component Main() {
    col {
        Sidebar()
        if active { row { on click => emit save() } }
    }
}
"#,
    );
    fs.insert_text(
        "widgets/src/library.fret",
        r#"@fret(1)
component Input(value: String = "") wraps headless::TextInput { row(w: 120dp) }
component Main(value: Secret<String>) wraps headless::TextInput { row(w: 120dp) }
component InternalRow() { text("row") }
component Preview(row_template: String) { row }
export component Empty() { frame }
export component Panel() {
    col {
        Preview(row_template: "InternalRow")
        host_slot(key: "details")
    }
}
skin Unused { @animation(frames: unused_frames, duration: 80ms, track: "unused") }
keyframes unused_frames { to { opacity: 0.5 } }
"#,
    );
    fs.insert_bytes(
        "widgets/assets/unused.png",
        b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x02".to_vec(),
    );

    let linked = linker::link(&fs, "app", None);
    assert!(linked.diagnostics.is_empty(), "{:?}", linked.diagnostics);
    let program = linked.program.ok_or("missing linked program")?;
    let (catalogs, errors) = PackageCatalogs::load(&fs, &program, None, &[]);
    assert!(errors.is_empty(), "{errors:?}");
    let manifest = &program
        .packages
        .get(program.root)
        .ok_or("missing root package")?
        .manifest;
    let options = CompileOptions::default();
    let encode = |projected| {
        let mut checked = check(
            &fs,
            &program,
            program.emission_modules().to_vec(),
            crate::typecheck::CheckConfig {
                role: PackageRole::App,
                profile: &options.mount_profile,
                catalogs: &catalogs,
                collect_contracts: true,
                cache: crate::CompiledPackageCache::shared_default(),
            },
        );
        assert!(
            checked
                .diagnostics
                .iter()
                .all(|item| item.severity != Severity::Error),
            "{:?}",
            checked.diagnostics
        );
        if projected {
            assert!(
                project(
                    &program,
                    &mut checked.checked,
                    PackageRole::App,
                    &options.mount_profile
                )
                .is_empty()
            );
            assert!(!checked.checked.owners.iter().any(|owner| {
                matches!(owner.name.as_str(), "Unused" | "unused_frames" | "Input")
                    || owner.name == "Main"
                        && program
                            .modules
                            .get(owner.module)
                            .is_some_and(|module| module.package != program.root)
            }));
            assert!(checked.checked.resources.assets.is_empty());
        }
        emit::encode(
            &program,
            checked.checked,
            checked.public_interface.as_ref(),
            manifest,
            &options,
        )
        .map_err(|_| "failed to encode checked App")
    };
    let original = encode(false)?;
    let projected = encode(true)?;
    let host = |bytes: &[u8]| {
        let (header, sections) = verify_fretb_envelope(
            bytes,
            None,
            &options.mount_profile,
            crate::blake3_128_domain,
            |_, _| false,
        )
        .map_err(|_| "could not verify bundle envelope")?;
        let section = sections
            .iter()
            .flatten()
            .find(|entry| entry.kind == SectionKind::HostBusBindings)
            .and_then(|entry| entry.slice(bytes))
            .ok_or("missing section 0x0A")?;
        Ok((header.binding_hash, section.to_vec()))
    };
    let (hash, bus) = host(&original.fretb)?;
    assert_eq!(host(&projected.fretb)?, (hash, bus.clone()));
    assert_eq!(
        SafeBytes(&bus).u32_le(8),
        Some(2),
        "both wrap descriptors must survive"
    );
    assert_eq!(original.row_templates, projected.row_templates);
    assert_eq!(original.internal_row_entries, ["widgets::InternalRow"]);
    assert_eq!(
        original.internal_row_entries,
        projected.internal_row_entries
    );
    let original = original.snapshot.ok_or("missing original ABI snapshot")?;
    let projected = projected.snapshot.ok_or("missing projected ABI snapshot")?;
    assert_eq!(
        original.public_entries,
        Some(["Empty", "Main", "Sidebar"].map(str::to_owned).into())
    );
    assert_eq!(original.public_entries, projected.public_entries);
    assert!(
        original
            .host_slots
            .contains_key(&("Sidebar".into(), "details".into()))
    );
    assert_eq!(original.host_slots, projected.host_slots);
    assert_eq!(original.host_schema_hash, projected.host_schema_hash);
    Ok(())
}

#[test]
fn retained_dependency_skin_matches_local_mod_property_bounds() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "host/fret.toml",
        "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text("host/src/main.fret", "@fret(1)\nexport component Main() { row as export part surface: Skin<Transform, Paint> }\n");
    fs.insert_text("patch/fret.toml", "[package]\nname = 'patch'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n[dependencies]\nstyles = { path = '../styles' }\n");
    fs.insert_text("styles/fret.toml", "[package]\nname = 'styles'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/main.fret'\n");
    for (property, valid, invalid) in [
        ("scale", "1.25", "2.0"),
        ("rotate", "10deg", "20deg"),
        (
            "outline",
            "{ width: 2dp, color: #fff }",
            "{ width: 9dp, color: #fff }",
        ),
    ] {
        for (value, fails) in [(valid, false), (invalid, true)] {
            for dependency in [false, true] {
                let skin = format!("skin Accent {{ {property}: {value} }}");
                fs.insert_text("styles/src/main.fret", format!("@fret(1)\nexport {skin}\n"));
                let declaration = if dependency {
                    "export { Accent } from \"styles\"".to_owned()
                } else {
                    format!("export {skin}")
                };
                fs.insert_text("patch/src/main.fret", format!("@fret(1)\n{declaration}\n@mod override Main {{ part surface {{ opacity: 0.5 }} }}\n"));
                let output = crate::compile_package(&fs, "patch", None, &CompileOptions::default());
                assert_eq!(
                    output.fretb.is_none(),
                    fails,
                    "{property}={value}, dependency={dependency}: {:?}",
                    output.diagnostics
                );
                if fails {
                    assert!(
                        output
                            .diagnostics
                            .iter()
                            .any(|diagnostic| diagnostic.code == "E613"
                                && diagnostic.message
                                    == format!("`{property}` exceeds the Mod property bounds")),
                        "{:?}",
                        output.diagnostics
                    );
                }
            }
        }
    }
}
