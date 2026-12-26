use fret_loader::{SectionKind, blake3_128, blake3_128_domain, verify_fretb_envelope};

use crate::{CompileOptions, MemoryPackageFs, compile_package_with_host_tags};

use super::{INVALID, LoadError, hash_token_tag};

#[test]
fn global_sources_distinguish_packages_with_the_same_module_path() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "app/fret.toml",
        "[package]\nname = 'app'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n[dependencies]\nalpha = { path = '../deps/one' }\nbeta = { path = '../deps/two' }\n",
    );
    fs.insert_text(
        "app/main.fret",
        r#"@fret(1)
import "alpha" as a
import "beta" as b
export component Main() { row { a::Panel(); b::Panel() } }
"#,
    );
    for (directory, package) in [("one", "alpha"), ("two", "beta")] {
        fs.insert_text(
            format!("deps/{directory}/fret.toml"),
            format!("[package]\nname = '{package}'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/main.fret'\n"),
        );
        fs.insert_text(
            format!("deps/{directory}/src/main.fret"),
            format!("@fret(1)\nstate title: String = {package:?}\nexport component Panel() {{ text(title) }}\n"),
        );
    }
    let output = crate::compile_package(&fs, "app", None, &CompileOptions::default());
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let mut sources: Vec<_> = output.global_sources.values().map(String::as_str).collect();
    sources.sort_unstable();
    assert_eq!(
        sources,
        [
            "alpha\0deps/one/src/main.fret",
            "beta\0deps/two/src/main.fret"
        ]
    );
    let standalone = |package: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "app/fret.toml",
            format!("[package]\nname = '{package}'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n"),
        );
        fs.insert_text(
            "app/src/main.fret",
            "@fret(1)\nstate count: Int = 0\nexport component Main() { text(f\"{count}\") }\n",
        );
        crate::compile_package(&fs, "app", None, &CompileOptions::default())
            .global_sources
            .into_values()
            .collect::<Vec<_>>()
    };
    assert_eq!(standalone("alpha"), ["alpha\0app/src/main.fret"]);
    assert_eq!(standalone("beta"), ["beta\0app/src/main.fret"]);
}

#[test]
fn syntax_hash_tokens_preserve_v1_discriminants() {
    use fret_syntax::SyntaxKind::{self, *};

    // Position in this table is the v1 hash tag, independent of parser enum order.
    let frozen: [SyntaxKind; 65] = [
        Bom,
        Whitespace,
        Newline,
        BareCr,
        LineComment,
        DocComment,
        BlockComment,
        Ident,
        NumCandidate,
        Color,
        String,
        Raw,
        FmtOpen,
        FmtText,
        FmtEscape,
        InterpOpen,
        FmtColon,
        FmtPrecision,
        InterpClose,
        FmtClose,
        LParen,
        RParen,
        LBracket,
        RBracket,
        LBrace,
        RBrace,
        Comma,
        Semicolon,
        Dot,
        DotDot,
        ColonColon,
        At,
        Amp,
        Dollar,
        Ellipsis,
        BindForward,
        Bind,
        Arrow,
        ThinArrow,
        Colon,
        ColonEq,
        Eq,
        Question,
        QuestionDot,
        Coalesce,
        Or,
        Pipe,
        And,
        Bang,
        EqEq,
        NotEq,
        Lt,
        Le,
        Gt,
        Ge,
        GtGt,
        GtGtEq,
        Plus,
        Minus,
        Star,
        Slash,
        Percent,
        Missing,
        ErrorToken,
        Eof,
    ];
    for (tag, kind) in (0u16..).zip(frozen) {
        assert_eq!(hash_token_tag(kind), Some(tag), "{kind:?}");
    }
    assert_eq!(hash_token_tag(Choreo), None);
}

fn template_hashes(source: &str, host_tags: &[&str]) -> Result<([u8; 16], [u8; 16]), LoadError> {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]\nname = 'snapshot'\nversion = '1.0.0'\nrole = 'app'\nentry = 'main.fret'\n",
    );
    fs.insert_text("main.fret", source);
    let options = CompileOptions::default();
    let output = compile_package_with_host_tags(&fs, "", None, &options, host_tags);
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
    Ok((blake3_128(rom), header.presentation_hash))
}

#[test]
fn keyed_loop_preserves_v1_template_bytes_and_presentation_hash() -> Result<(), LoadError> {
    let (rom, presentation) = template_hashes(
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
        &["column"],
    )?;
    // The frozen fixture uses an explicitly supplied host tag and keeps its loop source identity.
    assert_eq!(
        rom,
        [
            0x0d, 0x16, 0xe5, 0x7b, 0x35, 0xe4, 0xb0, 0xcc, 0x6d, 0xeb, 0xa6, 0xf4, 0x53, 0xec,
            0x10, 0x5b
        ]
    );
    assert_eq!(
        presentation,
        [
            0xa1, 0xe4, 0xc4, 0xa5, 0x88, 0x49, 0xbc, 0x90, 0xb6, 0xde, 0x3c, 0xa8, 0x0c, 0xd6,
            0x7d, 0x3b
        ]
    );
    Ok(())
}

#[test]
fn choreo_condition_preserves_v1_template_bytes_and_presentation_hash() -> Result<(), LoadError> {
    let (rom, presentation) = template_hashes(
        r#"@fret(1)
extern readonly ready: Bool = "ready"
extern readonly paused: Bool = "paused"
keyframes reveal { from { opacity: 0 } to { opacity: 1 } }
export component Screen() {
    choreography flow(ready && !paused) {
        from false -> true {
            &panel { play reveal duration: 160ms curve: .linear }
        }
    }
    frame &panel(w: 100px, h: 40px)
}
"#,
        &[],
    )?;
    // Captured from the v1 compiler before tightening ROM verification.
    assert_eq!(
        rom,
        [
            0x73, 0x35, 0xae, 0x4b, 0xe8, 0xeb, 0xcd, 0x5b, 0x63, 0x7e, 0x2a, 0xc8, 0x75, 0x61,
            0xec, 0xb2,
        ]
    );
    assert_eq!(
        presentation,
        [
            0xac, 0x0a, 0x06, 0xc8, 0xc1, 0x25, 0xbd, 0xf3, 0x04, 0xf9, 0xc2, 0x36, 0x7a, 0x18,
            0x40, 0x63,
        ]
    );
    Ok(())
}

#[test]
fn green_digests_match_rom_hashes_and_sibling_correspondence() -> Result<(), LoadError> {
    use crate::hir::{self, DigestSite, ExactDigest};
    use fret_syntax::SyntaxKind as K;
    for content in [
        r#"if active { if ready { for x in xs key x { text(f"{{{x}}}") } } else { for x in xs key x { row } } }"#,
        "match state { .Ready => { for x in xs key x { row } } .Idle => { for x in xs key x { frame } } }",
        "slot item(value: active) { for x in xs key x { row }; for x in xs key x { frame } }",
        "Child { fill item { for x in xs key x { row }; for x in xs key x { frame } } }",
        "for x in @virtual(xs, extent: 24dp) { row }; for x in @virtual(xs, extent: 24dp) { frame }",
    ] {
        let src = format!(
            r#"@fret(1)
export component Panel(title: String = (("a\nb"))) {{ {content} }}"#
        );
        let parsed = fret_syntax::parse(&src);
        assert!(parsed.is_ok(), "{content} {:?}", parsed.diagnostics());
        let lowered = hir::lower(parsed.cursor()).map_err(|_| INVALID)?;
        let b = lowered.hir.bodies().first().ok_or(INVALID)?.as_ref();
        let root = parsed.root();
        for (kind, site) in [
            (K::ForSource, DigestSite::LoopHeader),
            (K::ForNode, DigestSite::Loop),
            (K::ParenExpr, DigestSite::Default),
        ] {
            let mut actual = b.digests().iter().filter(|d| d.site == site);
            for node in root
                .descendants()
                .filter(|n| n.kind() == kind && n.parent().is_none_or(|p| p.kind() != K::ParenExpr))
            {
                let mut hash = crate::Blake3Hasher::new();
                super::hash_syntax(&node, &mut hash)?;
                assert_eq!(
                    hash.finalize().get(..8),
                    Some(
                        actual
                            .next()
                            .ok_or(INVALID)?
                            .digest
                            .0
                            .to_le_bytes()
                            .as_slice()
                    )
                );
            }
            assert!(actual.next().is_none());
        }
        let mut group = crate::Blake3Hasher::new();
        for d in b.exact() {
            if let ExactDigest::Correspondence(_, value) = d {
                group.update(value);
            }
        }
        let expected = format!("loop-group:{}", crate::public_interface::digest_hex(group));
        let symbols = super::loop_group_symbols(&root)?;
        assert_eq!(symbols.len(), 2, "{content}");
        assert!(symbols.values().all(|s| *s == expected), "{content}");
    }
    Ok(())
}
