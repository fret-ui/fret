//! Compiler structural-mutation & Emit-Firewall fuzzer.
//!
//! Exercises parsing, HIR lowering, semantic checking, binary `.fretb`/`.fretpak` emission,
//! and `fret-loader` / `FretBundle` verification across structurally mutated `@fret(1)` modules,
//! enforcing four universal compiler invariants:
//!
//! 1. **No Panic / Bounded Execution**: Parse, check, compile, and loader verification never
//!    panic, and every reported span (including `related_spans`) lies on valid UTF-8 boundaries.
//! 2. **Emit Firewall Soundness**: Any `Severity::Error` diagnostic blocks `.fretb`/`.fretpak`
//!    emission (never emits a poisoned bundle).
//! 3. **Verified Loader Parity**: Every emitted `.fretb` (and `.fretpak`) passes canonical
//!    role-checked `fret-loader` envelope verification, independent binding-hash verification,
//!    packed-vs-standalone `.fretb` byte equality, and `FretBundle` / `ModArchive` full decoding.
//! 4. **Deterministic Diagnostics & Output**: Identical cold runs and
//!    `compile_package_with_contracts` produce exact equal ordered `Vec<CompilerDiagnostic>` and
//!    byte-identical `.fretb` / `.fretpak` output for both App and Mod packages.

use std::collections::BTreeMap;

use fret_compiler::{
    CompileOptions, CompileOutput, CompilerDiagnostic, MemoryPackageFs, Severity, compile_package,
    compile_package_with_contracts, parse_module_source,
};
use fret_data::runtime::{FretBundle, ModArchive};
use fret_loader::{
    BundleRole, MountProfile, blake3_128, blake3_128_domain, verify_fretb_envelope_for_role,
    verify_mod_fretpak_bundle,
};

use crate::MAX_INPUT_BYTES;

/// Summary of one [`compile_invariants`] fuzz execution.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct CompileInvariantsReport {
    /// Total candidate App modules checked (`raw_modules_checked + structured_modules_checked`).
    pub modules_checked: usize,
    /// Raw UTF-8 candidate App modules checked directly.
    pub raw_modules_checked: usize,
    /// Structurally synthesized & mutated candidate App modules checked.
    pub structured_modules_checked: usize,
    /// Candidate App modules that compiled cleanly and passed `fret-loader` / `FretBundle`.
    pub bundles_emitted: usize,
    /// Candidate App modules rejected by the compiler with at least one `Severity::Error`.
    pub error_rejections: usize,
    /// Candidate Mod packages checked (and `.fretpak`-verified when emitted).
    pub mods_checked: usize,
    /// Candidate Mod packages that emitted a verified `.fretb` and `.fretpak`.
    pub mods_emitted: usize,
    /// Candidate Mod packages rejected by the compiler with at least one `Severity::Error`.
    pub mod_error_rejections: usize,
}

const APP_MANIFEST: &str = "\
[package]
name = 'fuzz_app'
version = '1.0.0'
role = 'app'
entry = 'src/main.fret'
[exports]
'.' = 'src/main.fret'
";

const MOD_MANIFEST: &str = "\
[package]
name = 'fuzz_mod'
version = '1.0.0'
role = 'mod'
entry = 'src/main.fret'
[mod]
target = 'fuzz_app'
target_version = '>=1.0, <2.0'
";

const WORKSPACE_MANIFEST: &str = "\
[workspace]
members = ['app', 'mod_pkg']
";

/// Compares two diagnostic slices for exact ordered equality across every field
/// (`path`, `span`, `code`, `severity`, `message`, `suggestion`, and `related_spans`).
pub fn assert_diagnostics_equal(
    left: &[CompilerDiagnostic],
    right: &[CompilerDiagnostic],
    context: &str,
) {
    assert_eq!(
        left, right,
        "{context}: diagnostics diverged in order, payload, or related spans"
    );
}

fn assert_outputs_equivalent(
    label: &str,
    out1: &CompileOutput,
    out2: &CompileOutput,
    out_contracts: &CompileOutput,
    expect_fretpak: bool,
) {
    assert_diagnostics_equal(
        &out1.diagnostics,
        &out2.diagnostics,
        &format!("{label} cold run #1 vs #2"),
    );
    assert_diagnostics_equal(
        &out1.diagnostics,
        &out_contracts.diagnostics,
        &format!("{label} compile_package vs compile_package_with_contracts"),
    );
    assert_eq!(
        out1.fretb, out2.fretb,
        "{label}: non-deterministic .fretb bytes across repeated cold runs"
    );
    assert_eq!(
        out1.fretb, out_contracts.fretb,
        "{label}: compile_package_with_contracts diverged in .fretb bytes"
    );
    assert_eq!(
        out1.fretpak, out2.fretpak,
        "{label}: non-deterministic .fretpak bytes across repeated cold runs"
    );
    assert_eq!(
        out1.fretpak, out_contracts.fretpak,
        "{label}: compile_package_with_contracts diverged in .fretpak bytes"
    );
    if !expect_fretpak {
        assert!(
            out1.fretpak.is_none(),
            "{label}: App compilation unexpectedly emitted .fretpak"
        );
    }
}

fn check_span_bounds(
    sources: &BTreeMap<&str, &str>,
    path: &str,
    span: (u32, u32),
    code: &str,
    message: &str,
) {
    let (start, end) = span;
    assert!(
        start <= end,
        "inverted diagnostic span {start}..{end} on `{path}` for {code}: {message}"
    );
    if let Some(source) = sources.get(path) {
        let start = start as usize;
        let end = end as usize;
        assert!(
            end <= source.len(),
            "diagnostic span {start}..{end} exceeds source length {} on `{path}` for {code}: {message}",
            source.len()
        );
        assert!(
            source.is_char_boundary(start) && source.is_char_boundary(end),
            "diagnostic span {start}..{end} splits UTF-8 scalar boundary on `{path}` for {code}: {message}"
        );
    }
}

fn check_diagnostic_spans(sources: &BTreeMap<&str, &str>, diags: &[CompilerDiagnostic]) {
    for diag in diags {
        if let Some(span) = diag.span {
            check_span_bounds(sources, &diag.path, span, &diag.code, &diag.message);
        }
        for related in diag.related_spans.as_slice() {
            check_span_bounds(
                sources,
                &related.path,
                related.span,
                &diag.code,
                &related.message,
            );
        }
    }
}

fn verify_module_invariants(
    source: &str,
    mod_source: Option<&str>,
    is_raw: bool,
    report: &mut CompileInvariantsReport,
) {
    let mut sources: BTreeMap<&str, &str> = BTreeMap::new();
    sources.insert("src/main.fret", source);
    sources.insert("app/src/main.fret", source);
    sources.insert("app/fret.toml", APP_MANIFEST);
    sources.insert("fret.toml", APP_MANIFEST);

    // Invariant 1a: lossless parse never panics, preserves every byte, and yields valid UTF-8 spans.
    let (parsed, syntax_diags) = parse_module_source("app/src/main.fret", source);
    assert_eq!(
        parsed.lossless_print(),
        source,
        "fret-syntax parse must roundtrip source text losslessly"
    );
    check_diagnostic_spans(&sources, &syntax_diags);
    let has_syntax_error = syntax_diags.iter().any(|d| d.severity == Severity::Error);

    let mut fs = MemoryPackageFs::new();
    if let Some(mod_src) = mod_source {
        sources.insert("fret.toml", WORKSPACE_MANIFEST);
        sources.insert("mod_pkg/fret.toml", MOD_MANIFEST);
        sources.insert("mod_pkg/src/main.fret", mod_src);
        fs.insert_text("fret.toml", WORKSPACE_MANIFEST);
        fs.insert_text("mod_pkg/fret.toml", MOD_MANIFEST);
        fs.insert_text("mod_pkg/src/main.fret", mod_src);
    }
    fs.insert_text("app/fret.toml", APP_MANIFEST);
    fs.insert_text("app/src/main.fret", source);

    let opts = CompileOptions::default();
    let out1 = compile_package(&fs, "app", None, &opts);
    let out2 = compile_package(&fs, "app", None, &opts);
    let out_contracts = compile_package_with_contracts(&fs, "app", None, &opts);

    report.modules_checked += 1;
    if is_raw {
        report.raw_modules_checked += 1;
    } else {
        report.structured_modules_checked += 1;
    }

    // Invariant 4: exact ordered diagnostics and identical bytes across all three compilations.
    assert_outputs_equivalent("App", &out1, &out2, &out_contracts, false);
    check_diagnostic_spans(&sources, &out1.diagnostics);

    // Invariant 2: Emit Firewall Soundness.
    let has_error = out1
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error);
    if has_syntax_error {
        assert!(
            out1.fretb.is_none(),
            "emit firewall violated: syntax errors present ({syntax_diags:?}) but .fretb emitted"
        );
    }
    if has_error {
        assert!(
            out1.fretb.is_none(),
            "emit firewall violated: Severity::Error diagnostics ({:?}) present but .fretb emitted",
            out1.diagnostics
        );
        assert!(
            out1.fretpak.is_none(),
            "emit firewall violated: App error still emitted .fretpak"
        );
    } else {
        assert!(
            out1.fretb.is_some(),
            "App compilation emitted neither .fretb nor any Severity::Error diagnostic: {:?}",
            out1.diagnostics
        );
    }

    // Invariant 3: Verified Loader Parity (decode once after byte equality is established).
    let profile = MountProfile::default();
    if let Some(ref bytes) = out1.fretb {
        let expected_binding_hash = out1
            .abi_snapshot
            .as_ref()
            .expect("clean App compilation must emit abi_snapshot")
            .host_schema_hash;
        let (header, _sections) = verify_fretb_envelope_for_role(
            bytes,
            Some(BundleRole::App),
            Some(expected_binding_hash),
            &profile,
            blake3_128_domain,
            |_, _| false,
        )
        .unwrap_or_else(|err| {
            panic!(
                "loader envelope rejected compiler-emitted App .fretb: {err:?}\nsource:\n{source}"
            )
        });
        assert_eq!(header.role, BundleRole::App);
        assert_eq!(header.binding_hash, expected_binding_hash);
        let bundle = FretBundle::from_fretb(bytes, &profile).unwrap_or_else(|err| {
            panic!(
                "FretBundle::from_fretb rejected compiler-emitted App .fretb: {err:?}\nsource:\n{source}"
            )
        });
        assert_eq!(bundle.header(), header);
        let pinned = FretBundle::from_fretb_with_binding_hash(
            bytes,
            &profile,
            expected_binding_hash,
        )
        .unwrap_or_else(|err| {
            panic!(
                "FretBundle binding_hash verification rejected compiler-emitted App .fretb: {err:?}"
            )
        });
        assert_eq!(pinned.header(), header);
        report.bundles_emitted += 1;
    } else {
        report.error_rejections += 1;
    }

    // Optional paired Mod check when the host App compiled cleanly.
    if let Some(mod_src) = mod_source
        && out1.fretb.is_some()
    {
        let (mod_parsed, mod_syntax_diags) = parse_module_source("mod_pkg/src/main.fret", mod_src);
        assert_eq!(mod_parsed.lossless_print(), mod_src);
        check_diagnostic_spans(&sources, &mod_syntax_diags);
        let mod_has_syntax_err = mod_syntax_diags
            .iter()
            .any(|d| d.severity == Severity::Error);

        let mod_opts = CompileOptions::default().with_pack_mod(true);
        let mod1 = compile_package(&fs, "mod_pkg", None, &mod_opts);
        let mod2 = compile_package(&fs, "mod_pkg", None, &mod_opts);
        let mod_contracts = compile_package_with_contracts(&fs, "mod_pkg", None, &mod_opts);
        report.mods_checked += 1;

        assert_outputs_equivalent("Mod", &mod1, &mod2, &mod_contracts, true);
        check_diagnostic_spans(&sources, &mod1.diagnostics);

        let mod_has_err = mod1
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error);
        if mod_has_syntax_err || mod_has_err {
            assert!(
                mod1.fretb.is_none() && mod1.fretpak.is_none(),
                "Mod emit firewall violated: errors {:?} but binary emitted",
                mod1.diagnostics
            );
            report.mod_error_rejections += 1;
        } else {
            let mod_bytes = mod1
                .fretb
                .as_deref()
                .expect("clean Mod compilation must emit .fretb");
            let pak_bytes = mod1
                .fretpak
                .as_deref()
                .expect("clean Mod compilation with pack_mod must emit .fretpak");
            let (mod_header, _sections) = verify_fretb_envelope_for_role(
                mod_bytes,
                Some(BundleRole::Mod),
                None,
                &profile,
                blake3_128_domain,
                |_, _| false,
            )
            .expect("loader envelope rejected compiler-emitted Mod .fretb");
            assert_eq!(mod_header.role, BundleRole::Mod);
            let mod_bundle = FretBundle::from_fretb(mod_bytes, &profile)
                .expect("FretBundle rejected compiler-emitted Mod .fretb");
            assert_eq!(mod_bundle.header(), mod_header);

            let verified_pak = verify_mod_fretpak_bundle(
                pak_bytes,
                None,
                &profile,
                blake3_128_domain,
                blake3_128,
                |_, _| false,
            )
            .expect("loader rejected compiler-emitted .fretpak");
            assert_eq!(verified_pak.header().role, BundleRole::Mod);
            assert_eq!(verified_pak.header(), mod_header);
            let packed_end = verified_pak
                .bundle_offset()
                .checked_add(verified_pak.bundle_len())
                .expect("verified .fretpak bundle span fits in usize");
            let packed_fretb = pak_bytes
                .get(verified_pak.bundle_offset()..packed_end)
                .expect("verified .fretpak bundle span lies within archive");
            assert_eq!(
                packed_fretb, mod_bytes,
                ".fretpak embedded entry-0 .fretb must byte-equal standalone Mod .fretb"
            );

            let _ = ModArchive::from_fretpak(pak_bytes, &profile)
                .expect("ModArchive rejected compiler-emitted .fretpak");
            report.mods_emitted += 1;
        }
    }
}

struct ByteCursor<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> ByteCursor<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn next_u8(&mut self) -> Option<u8> {
        let byte = *self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(byte)
    }

    fn next_or(&mut self, fallback: u8) -> u8 {
        self.next_u8().unwrap_or(fallback)
    }
}

/// Structurally constructs a multi-declaration `@fret(1)` module and applies byte-driven
/// structural mutations across declaration kinds, duplicate items/fields/params, cycles,
/// bad types/nullables, out-of-domain math, named calls, or-patterns, and syntax corruption.
fn synthesize_mutated_module(input: &[u8]) -> (String, Option<String>) {
    let mut cur = ByteCursor::new(input);
    let header_byte = cur.next_or(0);
    let mut feature_mask = cur.next_or(0x3f);
    let mut_count = usize::from(cur.next_or(0) % 6);

    // Pre-decode mutations so duplicate-declaration mutations force-enable their prerequisite
    // base declarations instead of accidentally emitting a single valid declaration.
    let mut mutations = Vec::with_capacity(mut_count);
    for idx in 0..mut_count {
        let op = cur.next_or((idx as u8).wrapping_mul(3));
        let arg = cur.next_or(idx as u8);
        if op.is_multiple_of(12) {
            match arg % 10 {
                1 => feature_mask |= 0x01,
                2 => feature_mask |= 0x02,
                4 | 5 => feature_mask |= 0x04,
                6 => feature_mask |= 0x20,
                7 => feature_mask |= 0x08,
                8 | 9 => feature_mask |= 0x10,
                _ => {}
            }
        }
        mutations.push((op, arg));
    }

    let mut decls: Vec<String> = Vec::new();
    let mut main_body: Vec<String> = Vec::new();
    let mut header_line = "@fret(1)".to_owned();

    // 1. tokens + theme
    decls.push(
        "export tokens Palette {\n    accent: Color = #3b82f6\n    surface: Color = #181a20\n    ink: Color = #f5f7fa\n    gap: Length = 8dp\n}"
            .to_owned(),
    );
    if feature_mask & 0x01 != 0 {
        decls.push("theme dark for Palette {\n    accent = #60a5fa\n}".to_owned());
        decls.push(
            "theme deep_dark for Palette extends dark {\n    surface = #0f172a\n}".to_owned(),
        );
    }

    // 2. struct + enum
    if feature_mask & 0x02 != 0 {
        decls.push("struct Pair<A, B> {\n    left: A\n    right: B\n}".to_owned());
        decls.push("struct Entry {\n    id: Int\n    label: String\n}".to_owned());
    }
    decls.push("export enum Tone { Neutral, Accent, Muted }".to_owned());
    decls.push("enum Payload { Level(Int), Tagged(name: String, active: Bool) }".to_owned());

    // 3. const + fn
    if feature_mask & 0x04 != 0 {
        decls.push("const base_step: Int = 2".to_owned());
        decls.push("const half_scale: Number = 0.5".to_owned());
        decls.push("fn add_scaled(a: Int, b: Int = 2) -> Int = a + b".to_owned());
        decls.push("fn identity<T>(x: T) -> T = x".to_owned());
    }

    // 4. keyframes + bus + keymap
    if feature_mask & 0x08 != 0 {
        decls.push(
            "keyframes pulse {\n    from { opacity: 0.6 }\n    to { opacity: 1.0 }\n}".to_owned(),
        );
    }
    let ping_target = if feature_mask & 0x10 != 0 {
        decls.push(
            "bus AppBus {\n    extern readonly count: Int\n    action ping()\n    action save(Int)\n}"
                .to_owned(),
        );
        decls.push("keymap Shortcuts {\n    @shortcut(\"Ctrl+S\", AppBus::ping)\n}".to_owned());
        "AppBus::ping"
    } else {
        decls.push("extern readonly count: Int = \"count\"".to_owned());
        decls.push("action ping() = \"ping\"".to_owned());
        "ping"
    };

    // 5. skin with match + when
    if feature_mask & 0x20 != 0 {
        decls.push(
            "skin CardSkin(tone: Tone = .Neutral) {\n    match tone {\n        .Neutral => { bg: $Palette.surface },\n        .Accent => { bg: $Palette.accent },\n        .Muted => { bg: $Palette.surface },\n    }\n    when .hover || .pressed { opacity: 0.9 }\n}"
                .to_owned(),
        );
    }

    // 6. helper component with named params & defaults
    decls.push(
        "component Helper(a: Int, b: Int = 1, label: String = \"ok\") {\n    row(gap: $Palette.gap) {\n        text(f\"{label}:{a + b}\")\n    }\n}"
            .to_owned(),
    );

    // 7. baseline Main component body
    let count_ref = if feature_mask & 0x10 != 0 {
        "AppBus::count"
    } else {
        "count"
    };
    let skin_prop = if feature_mask & 0x20 != 0 {
        ", skin: CardSkin(tone: tone)"
    } else {
        ""
    };
    main_body.push(
        "    let tone_rank = match tone {\n        .Neutral | .Accent => 1,\n        .Muted => 2,\n    }"
            .to_owned(),
    );
    main_body.push(
        "    let payload: Payload = .Tagged(name: \"ok\", active: true)\n    let payload_rank = match payload {\n        .Level(n) => n,\n        .Tagged(name: _, active: true | false) => 2,\n    }"
            .to_owned(),
    );
    if feature_mask & 0x04 != 0 {
        main_body.push(format!(
            "    let computed_val = add_scaled(b: base_step, a: identity(tone_rank + payload_rank + {count_ref}))"
        ));
    } else {
        main_body.push(format!(
            "    let computed_val = tone_rank + payload_rank + {count_ref}"
        ));
    }
    main_body.push("    Helper(b: 3, a: computed_val, label: \"main\")".to_owned());
    main_body.push(format!(
        "    frame &card(w: 100%, bg: $Palette.surface, color: $Palette.ink{skin_prop}) @theme(patch: {{ $Palette.ink: #ffffff }}) as export part card: Skin<Paint> {{\n        button(key: \"go\", w: 96dp) {{\n            on click => emit {ping_target}()\n            text(f\"{{computed_val}}\")\n        }}\n    }}"
    ));

    let mut include_mod = header_byte & 0x01 != 0;
    let mut mod_body = String::from(
        "@fret(1)\n@mod override Main {\n    part card {\n        when .hover { opacity: 0.75 }\n    }\n}\n",
    );
    let mut truncate_at: Option<usize> = None;

    // Apply byte-driven structural mutations.
    for (op, arg) in mutations {
        match op % 12 {
            // 0: Duplicate top-level declarations (prerequisites force-enabled above).
            0 => {
                let dup = match arg % 10 {
                    0 => "tokens Palette {\n    accent: Color = #000000\n}".to_owned(),
                    1 => "theme dark for Palette {\n    accent = #ff0000\n}".to_owned(),
                    2 => "struct Entry {\n    id: Int\n}".to_owned(),
                    3 => "enum Tone { Neutral, Alt }".to_owned(),
                    4 => "const base_step: Int = 9".to_owned(),
                    5 => "fn add_scaled(a: Int, b: Int = 1) -> Int = a - b".to_owned(),
                    6 => "skin CardSkin(tone: Tone = .Neutral) {\n    bg: #111111\n}".to_owned(),
                    7 => "keyframes pulse {\n    from { opacity: 0.1 }\n    to { opacity: 0.9 }\n}"
                        .to_owned(),
                    8 => format!(
                        "keymap Shortcuts {{\n    @shortcut(\"Ctrl+S\", {ping_target})\n}}"
                    ),
                    _ => "bus AppBus {\n    extern readonly count: Int\n}".to_owned(),
                };
                decls.push(dup);
            }
            // 1: Duplicate fields / keys / variants / token slots / patch keys.
            1 => match arg % 7 {
                0 => decls.push(
                    "tokens DupTok {\n    accent: Color = #111111\n    accent: Color = #222222\n}"
                        .to_owned(),
                ),
                1 => decls.push(
                    "theme dup_theme for Palette {\n    accent = #111111\n    accent = #222222\n}"
                        .to_owned(),
                ),
                2 => decls.push("struct DupStruct {\n    x: Int\n    x: String\n}".to_owned()),
                3 => decls.push("enum DupEnum { Alpha, Alpha }".to_owned()),
                4 => decls.push(
                    "bus DupBus {\n    extern readonly a: Int = \"same.key\"\n    extern readonly b: Int = \"same.key\"\n}"
                        .to_owned(),
                ),
                5 => main_body.push(
                    "    frame(w: 20dp) @theme(patch: { $Palette.accent: #111111, $Palette.accent: #222222 })"
                        .to_owned(),
                ),
                _ => decls.push(format!(
                    "keymap DupKeys {{\n    @shortcut(\"Ctrl+K\", {ping_target})\n    @shortcut(\"Ctrl+K\", {ping_target})\n}}"
                )),
            },
            // 2: Duplicate parameters or generic type parameters.
            2 => {
                let decl = match arg % 4 {
                    0 => "fn dup_param(x: Int, x: Int) -> Int = x",
                    1 => "fn dup_ty<T, T>(x: T) -> T = x",
                    2 => "struct DupGen<T, T> { value: T }",
                    _ => "component DupComp<T, T>(a: T, a: Int = 1) { frame }",
                };
                decls.push(decl.to_owned());
            }
            // 3: Inject cycles (struct, enum, theme extends, const, fn, skin spread, component).
            3 => match arg % 7 {
                0 => decls.push("struct CycA { b: CycB }\nstruct CycB { a: CycA }".to_owned()),
                1 => decls.push(
                    "enum EnumCycA { Wrap(EnumCycB) }\nenum EnumCycB { Wrap(EnumCycA) }".to_owned(),
                ),
                2 => decls.push(
                    "theme cyc_t1 for Palette extends cyc_t2 { accent = #111111 }\ntheme cyc_t2 for Palette extends cyc_t1 { surface = #222222 }"
                        .to_owned(),
                ),
                3 => decls.push("const cyc_a: Int = cyc_b\nconst cyc_b: Int = cyc_a".to_owned()),
                4 => decls.push(
                    "fn cyc_f(x: Int) -> Int = cyc_g(x)\nfn cyc_g(x: Int) -> Int = cyc_f(x)"
                        .to_owned(),
                ),
                5 => decls.push("skin CycS1 { ...CycS2 }\nskin CycS2 { ...CycS1 }".to_owned()),
                _ => {
                    decls.push(
                        "component RecA(n: Int) { RecB(n: n) }\ncomponent RecB(n: Int) { RecA(n: n) }"
                            .to_owned(),
                    );
                    main_body.push("    RecA(n: 1)".to_owned());
                }
            },
            // 4: Bad types, nullable mismatches, and dynamic @theme(patch:).
            4 => {
                let stmt = match arg % 6 {
                    0 => "    let bad_num: Int = \"not-an-int\"",
                    1 => "    let opt_num: Int? = null\n    let non_opt: Int = opt_num",
                    2 => "    let bad_variant: Tone = .NoSuchVariant",
                    3 => "    frame(w: \"not-a-length\", bg: 42)",
                    4 => "    frame @theme(patch: { $Palette.accent: tone })",
                    _ => "    let bad_color: Color = 12dp",
                };
                main_body.push(stmt.to_owned());
            }
            // 5: Out-of-domain math, division/modulo by zero, overflow, and unit mismatch.
            5 => {
                let stmt = match arg % 6 {
                    0 => "    let div_zero = 1 / 0",
                    1 => "    let mod_zero = 5 % 0",
                    2 => "    let zero_div = 0.0 / 0.0",
                    3 => "    let overflow_i = 9223372036854775807 + 1",
                    4 => "    let bad_units = 4dp + 12ms",
                    _ => "    frame(w: clamp(20dp, 10dp, 5dp), opacity: -2.0)",
                };
                main_body.push(stmt.to_owned());
            }
            // 6: Named call mutations (reordered valid, duplicate named, unknown named, missing required, mixed).
            6 => {
                let call = match arg % 5 {
                    0 => "    Helper(label: \"reordered\", b: 4, a: 7)",
                    1 => "    Helper(a: 1, a: 2)",
                    2 => "    Helper(a: 1, nonexistent: 9)",
                    3 => "    Helper(b: 2)",
                    _ => "    Helper(b: 2, 1)",
                };
                main_body.push(call.to_owned());
            }
            // 7: Match & or-pattern mutations (non-exhaustive, duplicate arm, tuple/nullable, mismatched types).
            7 => {
                let stmt = match arg % 5 {
                    0 => "    let partial = match tone { .Neutral | .Accent => 1 }",
                    1 => {
                        "    let dup_arm = match tone { .Neutral | .Accent => 1, .Accent => 2, _ => 3 }"
                    }
                    2 => {
                        "    let pair_val: (Tone?, Bool) = (tone, true)\n    let res = match pair_val { (null, _) => 0, (.Neutral | .Accent, true | false) => 1, _ => 2 }"
                    }
                    3 => "    let bad_arm = match tone { .Neutral => 1, _ => \"mismatch\" }",
                    _ => "    let bad_pat = match tone { .Level(a, b) => a, _ => 0 }",
                };
                main_body.push(stmt.to_owned());
            }
            // 8: Bus visibility / keymap / keyframes edge cases.
            8 => match arg % 4 {
                0 => decls.push("export bus BadBus {\n    action x()\n}".to_owned()),
                1 => decls.push(
                    "keymap MissingAction {\n    @shortcut(\"Ctrl+M\", no_such_action)\n}".to_owned(),
                ),
                2 => decls.push(
                    "keyframes bad_kf {\n    from { opacity: \"bad\" }\n    to { opacity: 2.0 }\n}"
                        .to_owned(),
                ),
                _ => decls
                    .push("export(package) bus PkgBus {\n    state bad: Int = 0\n}".to_owned()),
            },
            // 9: Mod mutation (valid override vs illegal Mod constructs vs truncated syntax).
            9 => {
                include_mod = true;
                mod_body = match arg % 4 {
                    0 => "@fret(1)\n@mod override Main {\n    part card {\n        when .hover || .pressed { opacity: 0.6 }\n    }\n}\n".to_owned(),
                    1 => "@fret(1)\n@mod override Main {\n    part missing_part {\n        when .hover { opacity: 0.5 }\n    }\n}\n".to_owned(),
                    2 => "@fret(1)\nbus IllegalModBus { action ping() }\n@mod override Main {\n    part card { opacity: 0.5 }\n}\n".to_owned(),
                    _ => "@fret(1)\n@mod override Main {\n    part card {\n        when .hover { opacity: 0.5\n".to_owned(),
                };
            }
            // 10: Header / syntax / delimiter corruption.
            10 => match arg % 5 {
                0 => header_line = "@fret(99)".to_owned(),
                1 => header_line = String::new(),
                2 => decls.push("component Broken(a: Int { row(w: [1, (2 +".to_owned()),
                3 => main_body.push("    text(\"unterminated string".to_owned()),
                _ => main_body.push("    /* unterminated block comment".to_owned()),
            },
            // 11: Controlled prefix truncation to exercise parser recovery & HIR/Sema on half-written modules.
            _ => {
                truncate_at = Some(usize::from(arg));
            }
        }
    }

    let mut source = String::with_capacity(1024);
    if !header_line.is_empty() {
        source.push_str(&header_line);
        source.push('\n');
    }
    for decl in &decls {
        source.push_str(decl);
        source.push('\n');
    }
    source.push_str("export component Main(tone: Tone = .Neutral) {\n");
    for line in &main_body {
        source.push_str(line);
        source.push('\n');
    }
    source.push_str("}\n");

    if let Some(ratio) = truncate_at
        && !source.is_empty()
    {
        let target = (source.len() * ratio) / 256;
        let cut = source.floor_char_boundary(target.min(source.len()));
        source.truncate(cut);
    }

    (source, include_mod.then_some(mod_body))
}

/// Runs the structural-mutation & Emit-Firewall compiler fuzzer over bounded arbitrary bytes.
///
/// - Valid UTF-8 inputs starting with `@fret` are checked directly as raw `@fret(1)` source
///   modules, making readable `.fret` corpus seeds first-class regression inputs.
/// - All other byte streams drive the deterministic structural `@fret(1)` generator & mutator
///   across all declaration kinds, duplicate declarations/fields/keys/params, cycles, type/math
///   faults, named calls, or-patterns, and syntax corruptions (and if valid UTF-8, also check
///   the raw text directly so headerless/malformed text files are covered too).
pub fn compile_invariants(input: &[u8]) -> Option<CompileInvariantsReport> {
    if input.is_empty() || input.len() > MAX_INPUT_BYTES {
        return None;
    }

    let mut report = CompileInvariantsReport::default();

    if let Ok(text) = std::str::from_utf8(input) {
        if text.trim_start().starts_with("@fret") {
            verify_module_invariants(text, None, true, &mut report);
            return Some(report);
        }
        // Raw malformed/headerless UTF-8 text still must uphold all four universal invariants.
        verify_module_invariants(text, None, true, &mut report);
    }

    let (source, mod_source) = synthesize_mutated_module(input);
    verify_module_invariants(&source, mod_source.as_deref(), false, &mut report);

    Some(report)
}
