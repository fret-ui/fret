use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};

fn compile(fs: &mut MemoryPackageFs, source: &str, manifest: &str) -> CompileOutput {
    fs.insert_text("ui/fret.toml", format!("[package]\nname = 'ui'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n{manifest}"));
    let source = format!("@fret(1)\n{source}");
    let parsed = fret_syntax::parse(&source);
    assert!(parsed.is_ok(), "{:#?}", parsed.diagnostics());
    fs.insert_text("ui/src/main.fret", &source);
    compile_package(fs, "ui", None, &CompileOptions::default())
}

fn fails(output: CompileOutput, code: &str) {
    assert!(output.fretb.is_none());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|d| d.code == code && d.severity == Severity::Error),
        "expected {code}: {:#?}",
        output.diagnostics
    );
}

#[test]
fn exhaustiveness_tracks_an_enum_through_a_cross_package_type_alias() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("lib/fret.toml", "[package]\nname = 'palette'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/types.fret'\n");
    fs.insert_text(
        "lib/src/types.fret",
        "@fret(1)\nexport enum Mode { Light, Dark }\n",
    );
    let deps = "[dependencies]\npalette = { path = '../lib' }\n";
    let source = r#"
import { Mode } from "palette"
type Alias = Mode
export component App(mode: Alias) {
    text(match mode { .Light => "light", .Dark => "dark" })
}
"#;
    fails(compile(&mut fs, source, deps), "E213");
    let exhaustive = source.replace(".Dark => \"dark\"", "_ => \"dark\"");
    let output = compile(&mut fs, &exhaustive, deps);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
}

#[test]
fn enum_payload_patterns_determine_coverage_and_reachability() {
    let mut fs = MemoryPackageFs::new();
    let source = |arms: &str| {
        format!(
            "enum E {{ A(Bool), B }}\nexport component App(e: E) {{\n    let result = match e {{ {arms} }}\n    text(f\"{{result}}\")\n}}"
        )
    };
    let partial = compile(&mut fs, &source(".A(true) => 1, .B => 2"), "");
    assert!(
        partial.diagnostics.iter().any(|d| {
            d.code == "E213" && d.severity == Severity::Error && d.message.contains(".A(false)")
        }),
        "{:#?}",
        partial.diagnostics
    );
    assert!(partial.fretb.is_none());

    for (first, warn) in [(".A(true)", false), (".A(_)", true)] {
        let input = source(format!("{first} => 1, .A(false) => 2, .B => 3").as_str());
        let output = compile(&mut fs, &input, "[lints]\nunreachable_match_arm = 'warn'\n");
        assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
        let warnings: Vec<_> = output
            .diagnostics
            .iter()
            .filter(|d| d.code == "unreachable_match_arm")
            .collect();
        assert_eq!(
            warnings.len(),
            usize::from(warn),
            "{:#?}",
            output.diagnostics
        );
        if let [warning] = warnings.as_slice() {
            assert_eq!(warning.severity, Severity::Warning);
            let (start, end) = warning.span.unwrap();
            assert_eq!(
                &format!("@fret(1)\n{input}")[start as usize..end as usize],
                ".A(false)"
            );
        }
    }
}

#[test]
fn nested_nullable_tuple_and_named_payload_patterns_share_coverage() {
    let mut fs = MemoryPackageFs::new();
    let source = r#"
enum Inner { Flag(Bool), Empty }
enum Outer { Data(flag: Inner?, enabled: Bool), Unit }
export component App(value: (Outer?, Bool)) {
    let result = match value {
        (null, _) => 0,
        (.Unit, _) => 1,
        (.Data(flag: null, ...), _) => 2,
        (.Data(flag: .Empty, ...), _) => 3,
        (.Data(flag: .Flag(true | false), enabled: false), _) => 4,
        (.Data(flag: .Flag(_), enabled: true), true | false) => 5,
    }
    text(f"{result}")
}
"#;
    let manifest = "[lints]\nunreachable_match_arm = 'deny'\n";
    let output = compile(&mut fs, source, manifest);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let partial = source.replace(".Flag(true | false)", ".Flag(true)");
    fails(compile(&mut fs, &partial, manifest), "E213");
}

#[test]
fn theme_inheritance_and_token_cycles_are_distinguished_from_invalid_slots() {
    let mut fs = MemoryPackageFs::new();
    for source in [
        "tokens Palette as palette { a: Length = $palette.b; b: Length = $palette.a }\n",
        "tokens Palette { pad: Length = 4dp }\ntheme light for Palette extends dark { pad = 6dp }\ntheme dark for Palette extends light { pad = 8dp }\n",
    ] {
        fails(compile(&mut fs, source, ""), "E409");
    }
    for source in [
        "tokens Palette { pad: Length = 50% }\n",
        "tokens Palette { pad: Length = 4dp }\ntheme dark for Palette { missing = 8dp }\n",
    ] {
        fails(compile(&mut fs, source, ""), "E413");
    }
    let acyclic = r#"
export tokens Palette as palette { base: Color = srgba(0.2, 0.3, 0.4, 1.0); accent: Color = $palette.base }
theme light for Palette { base = #fefefe }
theme lighter for Palette extends light { base = with_alpha(#fff, 0.8) }
export component App() { row(bg: $palette.accent) @theme(apply: lighter) }
"#;
    let output = compile(&mut fs, acyclic, "");
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
}

#[test]
fn live_reads_are_rejected_in_skins_and_keyframes() {
    let mut fs = MemoryPackageFs::new();
    fails(
        compile(
            &mut fs,
            "extern value: Number\nskin Faded { opacity: value }\n",
            "",
        ),
        "E416",
    );
    fails(
        compile(
            &mut fs,
            "extern value: Number\nkeyframes fade { to { opacity: value } }\n",
            "",
        ),
        "E417",
    );
}

#[test]
fn reads_of_unbacked_inout_follow_short_circuit_presence_facts() {
    let mut fs = MemoryPackageFs::new();
    let relay = r#"
component Relay(inout? value: Bool) {
    if is_provided(value) && value { row }
    if !is_provided(value) || value { row }
    row(wrap: is_provided(value) ? value : false)
}
export component App() { Relay() }
"#;
    let output = compile(&mut fs, relay, "");
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    fails(
        compile(
            &mut fs,
            &relay.replace("is_provided(value) && value", "is_provided(value) || value"),
            "",
        ),
        "E415",
    );
}

#[test]
fn sources_check_declared_fonts_assets_and_canonical_message_keys() {
    let mut fs = MemoryPackageFs::new();
    fails(
        compile(
            &mut fs,
            "export component App() { text(\"text\", font_family: \"Missing\") }",
            "",
        ),
        "E605",
    );
    fails(
        compile(
            &mut fs,
            "export component App() { image(\"assets/missing.png\") }",
            "",
        ),
        "E606",
    );
    fs.insert_text("ui/locales/en-US.ftl", "known = Hello {$who}\n");
    let manifest = "[i18n]\ncanonical = 'locales/en-US.ftl'\n";
    fails(
        compile(
            &mut fs,
            "export component App() { text(t(\"unknown\")) }",
            manifest,
        ),
        "E607",
    );
    fails(
        compile(
            &mut fs,
            "export component App() { text(t(\"known\", args: { name: \"A\" })) }",
            manifest,
        ),
        "E607",
    );
}

fn accepts(source: &str) {
    let result = compile(&mut MemoryPackageFs::new(), source, "");
    assert!(
        result.fretb.is_some(),
        "{source}\n{:#?}",
        result.diagnostics
    );
}

#[test]
fn enum_branch_constraints() {
    for expr in [
        "a ? Choice::A : .B",
        "a ? .A : Choice::B",
        "a ? .A : a ? Choice::B : .A",
        "match a { true => .A, false => Choice::B }",
        "v ?? .A",
    ] {
        accepts(&format!(
            r#"enum Choice {{ A, B }}
export component App(a: Bool, v: Choice?) {{
    let result = {expr}
    let annotated: Choice = a
        ? .A
        : .B
    text(match result {{
        .A => a ? "on" : "ok"
        .B => "off"
    }})
}}"#
        ));
    }
    fails(
        compile(
            &mut MemoryPackageFs::new(),
            "enum Choice { A, B }\nexport component App(a: Bool) { let result = a ? .A : .B; text(\"x\") }",
            "",
        ),
        "E205",
    );
}

#[test]
fn ratio_inputs() {
    accepts(
        r#"struct Config { alpha: Ratio }
component Child(value: Ratio) { frame(opacity: value) }
export component App() {
    let a: Ratio = 0
    let b: Ratio = 1
    let cfg: Config = {alpha: 1}
    col { Child(value: 0); Child(value: 1); Child(value: cfg.alpha) }
}"#,
    );
    accepts(
        "const zero: Ratio = 0\nconst one: Ratio = 1\nconst fraction: Ratio = ratio_div(1, 2, 1)\nexport component App(n: Int, d: Number) { frame(opacity: ratio_div(n, d, 0)) }",
    );
    for expr in [
        "2",
        "-1",
        "n",
        "ratio_div(1, 2, n)",
        "ratio_div(true, 2, 0)",
    ] {
        fails(
            compile(
                &mut MemoryPackageFs::new(),
                &format!(
                    "export component App(n: Int) {{ let value: Ratio = {expr}; frame(opacity: value) }}"
                ),
                "",
            ),
            "E205",
        );
    }
}

#[test]
fn sizing_helpers() {
    for expr in [
        "at_most()",
        "at_least(10dp)",
        "at_most(.auto, 20dp)",
        "at_least(true, 50%)",
        "at_most(1.4x)",
    ] {
        let out = compile(
            &mut MemoryPackageFs::new(),
            &format!("export component App() {{ frame(w: {expr}) }}"),
            "",
        );
        assert!(out.fretb.is_none(), "{expr}");
    }
    for expr in [
        "clamp(240dp, 50%, .unbounded)",
        "at_least(240dp, 50%)",
        "at_most(320dp)",
        "at_most(50%, 320dp)",
        "at_least(minimum, 50%)",
    ] {
        accepts(&format!(
            "export component App(minimum: Length) {{ frame(w: {expr}) }}"
        ));
    }
}

#[test]
fn layout_names() {
    use fret_loader::schema::BuiltinProp;
    for key in ["offset_inline", "offset_block"] {
        assert!(
            BuiltinProp::from_name(key)
                .unwrap()
                .in_capability("Placement")
        );
    }
    accepts("struct Row { column: String }\nexport component App(row: Row) { text(row.column) }");
    accepts(
        "component Child(padding: Length) { frame(pad: padding) }\nexport component App() { stack { Child(padding: 1dp) } }",
    );
    accepts("export component App() { stack { frame(offset_inline: 2dp, offset_block: 3dp) } }");
    for props in [
        "padding: 2dp",
        "dir: .column",
        "offset_inline: 2dp, offset_x: 1dp",
        "offset_block: 2dp, offset_y: 1dp",
    ] {
        let out = compile(
            &mut MemoryPackageFs::new(),
            &format!("export component App() {{ stack {{ flow({props}) }} }}"),
            "",
        );
        assert!(out.fretb.is_none(), "{props}");
    }
}

#[test]
fn query_paints() {
    for (rule, code) in [
        ("when container.w > 30dp { w: 20dp }", "E304"),
        (
            "frame { when container.w > 30dp && .hover { bg: #fff } }",
            "E308",
        ),
    ] {
        fails(
            compile(
                &mut MemoryPackageFs::new(),
                &format!(
                    "export component App() {{ col(w: 100vw) @container(axis: .inline) {{ {rule} }} }}"
                ),
                "",
            ),
            code,
        );
    }
    accepts(
        "export component App() { col(w: 100vw) @container(axis: .inline) { frame { when container.w > 30dp { bg: #123; opacity: 0.5; blend_mode: .multiply } } } }",
    );
}

#[test]
fn precise_line_height() {
    accepts(
        r#"tokens T { absolute:TextStyle={line_height:24dp} }
export component App(){ col {text("abs", text_style:$T.absolute);text("ratio",text_style:{font_size:12dp,line_height:1.4x})} }"#,
    );
    for height in [
        "20dp",
        "20px",
        "1.25rem",
        "1.4x",
        "1rem + 4dp",
        "calc(1rem + 4dp)",
    ] {
        accepts(&format!(
            r#"export component App() {{ text("One", font_size: 13dp, line_height: {height}) }}"#
        ));
    }
    for height in ["20%", "1.4", "1rem + 2%", "calc(1rem + 2%)", "calc(1.4)"] {
        fails(
            compile(
                &mut MemoryPackageFs::new(),
                &format!(r#"export component App() {{ text("One", line_height: {height}) }}"#),
                "",
            ),
            "E205",
        );
    }
    accepts(
        r#"tokens Type { body: TextStyle = {font_size:13dp, line_height:20dp} }
export component App() { text("One", text_style:$Type.body) }"#,
    );
}

#[test]
fn hard_line_operators_and_all_match_forms_compile_together() {
    accepts(
        r#"struct Model { next: ModelRef? }
struct ModelRef { count: Int }
skin Highlight(active: Bool, strength: Ratio) {
    match active { true => { opacity: strength }, false => { opacity: 0.0 } }
}
export component App(model: Model?, ready: Bool) {
    let count = model
        ?.next
        ?.count
        ?? 0
    let active = count
        != 0
        && ready
        || count
        == 2
    let label = match active {
        true => ready
            ? "ready"
            : "pending"
        false => "empty",
    }
    col(skin: Highlight(active: active, strength: 1)) {
        match active { true => { text(label) }, false => { frame() } }
    }
}"#,
    );
}

#[test]
fn line_box_features_are_derived_from_the_payload() {
    use fret_loader::*;
    for (source, required) in [
        (
            r#"component Child(line_height:Length){text("x",w:line_height,line_height:1.3x)}
export component App(){Child(line_height:20dp)}"#,
            false,
        ),
        (
            r#"component Child(line_height:Length){text("x",w:line_height,line_height:20dp)}
export component App(){Child(line_height:20dp)}"#,
            true,
        ),
        (
            r#"export component App(){text("a",line_height:1.5x)}"#,
            false,
        ),
        (
            r#"tokens T { a:TextStyle={line_height:1.5x} }
export component App(){text("a",text_style:$T.a)}"#,
            false,
        ),
        (
            r#"tokens T { h:Length=20dp }
export skin Label { line_height:$T.h }
export component App(){text("a")}"#,
            true,
        ),
        (
            r#"tokens T { a:TextStyle={line_height:20dp} }
export component App(){text("a",text_style:$T.a)}"#,
            true,
        ),
        (
            r#"export component App(){text("a",line_height:20dp)}"#,
            true,
        ),
        (
            r#"export component App(b:Bool){text("a",line_height:b ? 20px : 2rem)}"#,
            true,
        ),
    ] {
        let result = compile(&mut MemoryPackageFs::new(), source, "");
        let mut bytes = result
            .fretb
            .unwrap_or_else(|| panic!("{source} {:?}", result.diagnostics))
            .to_vec();
        let verify = |b: &[u8]| {
            verify_fretb_envelope(
                b,
                None,
                &MountProfile::default(),
                blake3_128_domain,
                |_, _| false,
            )
            .map(|(h, _)| h.abi_contract.required_features)
        };
        let flags = verify(&bytes).unwrap();
        assert_eq!(
            flags & ABI_FEAT_ABSOLUTE_LINE_HEIGHT != 0,
            required,
            "{source}"
        );
        if required {
            bytes[FRETB_ABI_CONTRACT_OFFSET..FRETB_DIGEST_OFFSET].copy_from_slice(
                &AbiContract::with_features(flags & !ABI_FEAT_ABSOLUTE_LINE_HEIGHT).to_le_bytes(),
            );
            let digest = blake3_128_domain(
                DOMAIN_CONTENT,
                &bytes[..FRETB_DIGEST_OFFSET],
                &bytes[FRETB_HEADER_LEN..],
            );
            bytes[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
            assert_eq!(verify(&bytes), Err(LoadError::IncompatibleAbiFingerprint));
        }
    }
}

#[test]
fn contextual_enum_and_ratio_operands() {
    for expr in [
        "(a ? .A : Choice::B) == Choice::A",
        "((a ? .A : null) ?? Choice::B) == Choice::A",
        "(a ? .A : r.choice) == Choice::A",
        "(a ? .A : pick()) == Choice::A",
    ] {
        accepts(&format!(
            r#"enum Choice {{ A,B }}
struct Rec {{ choice:Choice }}
fn pick() -> Choice = Choice::A
export component App(a:Bool,r:Rec) {{ let yes = {expr}; text(yes ? "a" : "b") }}"#
        ));
    }
    fails(
        compile(
            &mut MemoryPackageFs::new(),
            r#"enum Choice { A,B }
export component App(a:Bool){let result=match a { true=>.A,false=>.B }; text("a")}"#,
            "",
        ),
        "E205",
    );
    accepts(
        r#"const fraction:Ratio=ratio_div(1,0,50%)
export component App(b:Bool,n:Int){col {frame(opacity:ratio_div(b ? n : 1,4,0)); frame(opacity:ratio_div(match b {true=>n,false=>1},4,fraction))}}"#,
    );
}

#[test]
fn placement_names_do_not_rename_component_parameters() {
    accepts(
        "component Child(offset_inline:Length, offset_x:Length){frame(w:offset_inline,h:offset_x)}
export component App(){Child(offset_inline:2dp,offset_x:3dp)}",
    );
    accepts(
        "component Child(inout offset_block:Length){frame(h:offset_block)}
export component App(){state n:Length=4dp;Child(offset_block <=> n)}",
    );
    use fret_loader::schema::{
        BuiltinProp, FlowDirKeyword, GridLanesDirKeyword, ScrollAxisKeyword,
    };
    assert!(BuiltinProp::from_name("padding").is_none());
    assert!(!BuiltinProp::ALL.iter().any(|p| p.as_str() == "padding"));
    for names in [
        FlowDirKeyword::NAMES,
        GridLanesDirKeyword::NAMES,
        ScrollAxisKeyword::NAMES,
    ] {
        assert!(names.contains(&"col"));
        assert!(!names.contains(&"column"));
    }
    for (logical, old, prop) in [
        ("offset_inline", "offset_x", BuiltinProp::OffsetX),
        ("offset_block", "offset_y", BuiltinProp::OffsetY),
    ] {
        assert_eq!(BuiltinProp::from_name(logical), Some(prop));
        assert_eq!(prop.as_str(), logical);
        assert_eq!(BuiltinProp::from_name(old), None);
        assert!(!BuiltinProp::ALL.iter().any(|p| p.as_str() == old));
    }
}

#[test]
fn physical_shadow_offsets_and_component_arguments_remain_valid() {
    let result = compile(
        &mut MemoryPackageFs::new(),
        r#"
tokens Ink { shadow: Color = #000 }
component Child(offset_x: Length, offset_y: Length) {
    frame(box_shadow: {offset_x: offset_x, offset_y: offset_y, color: $Ink.shadow}) {
        text("Label", text_shadow: {offset_x: 1px, offset_y: 2px, blur: 0px, color: $Ink.shadow})
    }
}
export component App() { Child(offset_x: 1px, offset_y: 2px) }
"#,
        "",
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(result.fretb.is_some());
}

#[test]
fn container_guards_reach_nested_styles() {
    for (body, code) in [
        ("when container.w > 30dp && .checked { bg:#abc }", "E308"),
        (
            "when .hover { when container.w > 30dp { bg:#abc } }",
            "E308",
        ),
        (
            "when container.w > 30dp { match b { true => { w:20dp }, false => { bg:#abc } } }",
            "E304",
        ),
        (
            "when container.w > 30dp { bg:#abc } else { when b { w:20dp } }",
            "E304",
        ),
    ] {
        fails(
            compile(
                &mut MemoryPackageFs::new(),
                &format!(
                    "export component App(b:Bool) {{col(w:100vw) @container(axis:.inline) {{ {body} }} }}"
                ),
                "",
            ),
            code,
        );
    }
}

#[test]
fn component_length_cannot_smuggle_a_percent_line_box() {
    for prop in ["line_height:h", "text_style:{line_height:h}"] {
        fails(
            compile(
                &mut MemoryPackageFs::new(),
                &format!(
                    r#"component Child(h:Length) {{ text("a",{prop}) }}
export component App() {{Child(h:50%)}}"#
                ),
                "",
            ),
            "E205",
        );
    }
}

#[test]
fn container_guards_survive_skin_expansion() {
    let style = "skin Width { when container.w > 30dp { w:22dp } }\nskin Adaptive { ...Width }";
    fails(
        compile(
            &mut MemoryPackageFs::new(),
            &format!(
                "{style}\nexport component App() {{col(skin:Adaptive) @container(axis:.inline) {{}}}}"
            ),
            "",
        ),
        "E304",
    );
    // AppSkin has no OP_LOAD_CONTAINER. Cross-axis reads are valid in
    // component-local rules, where the parent supplies the inline axis.
    fails(
        compile(
            &mut MemoryPackageFs::new(),
            &format!(
                "{style}\nexport component App() {{col(skin:Adaptive) @container(axis:.block) {{}}}}"
            ),
            "",
        ),
        "E308",
    );
    accepts(
        "export component App(){col(w:100vw) @container(axis:.inline) {col(h:100px) @container(axis:.block) {when container.w > 30dp {w:22dp}}}}",
    );
    fails(
        compile(
            &mut MemoryPackageFs::new(),
            "skin Active { when container.w > 30dp { when .checked { bg:#abc } } }\nskin Merged { ...Active }\nexport component App(){row(skin:Merged)}",
            "",
        ),
        "E308",
    );
}

#[test]
fn line_height_result_proofs() {
    accepts(r#"export component Child(h:Length) {text("x",line_height:h == 10dp ? 20dp : 12dp)}"#);
    for source in [
        r#"export component Child(h:Length?) {text("x",line_height:h ?? 20dp)}"#,
        r#"struct Rec {h:Length}
export component Child(s:Rec) {text("x",line_height:s.h)}"#,
        r#"export component Child(h:Length,b:Bool) {text("x",line_height:b ? h : 1.4x)}"#,
        r#"export component Child(b:Bool) {text("x",line_height:b ? 10% : 1.4x)}"#,
        r#"export component Child(b:Bool) {text("x",w:b ? 10dp : 1.4x)}"#,
    ] {
        fails(compile(&mut MemoryPackageFs::new(), source, ""), "E205");
    }
}

#[test]
fn clamp_equivalence() {
    for (short, full, ok) in [
        ("at_least(10dp,0)", "clamp(10dp,0,.unbounded)", true),
        ("at_most(0,30dp)", "clamp(0dp,0,30dp)", true),
        ("at_most(-10dp)", "clamp(0dp,.fit,-10dp)", false),
        ("at_most(20dp,-10dp)", "clamp(0dp,20dp,-10dp)", false),
    ] {
        for expr in [short, full] {
            let source = format!("export component App() {{frame(w:{expr})}}");
            if ok {
                accepts(&source)
            } else {
                fails(compile(&mut MemoryPackageFs::new(), &source, ""), "E215")
            }
        }
    }
}

#[test]
fn duplicate_style_properties() {
    for style in [
        "translate_x:2dp;x:4dp",
        "when .hover { translate_y:1dp;y:2dp }",
        "match b {true=>{translate_y:1dp;y:2dp},false=>{bg:#fff}}",
        "offset_inline:2dp;offset_inline:4dp",
        "when .hover { offset_block:1dp;offset_block:2dp }",
        "match b {true=>{offset_block:1dp;offset_block:2dp},false=>{bg:#fff}}",
    ] {
        fails(
            compile(
                &mut MemoryPackageFs::new(),
                &format!("skin A(b:Bool=true){{{style}}}\nexport component App(){{frame(skin:A)}}"),
                "",
            ),
            "E_DUPLICATE_PROP",
        );
    }
    accepts(
        "skin A {offset_inline:1dp;when .hover {offset_inline:2dp}}\nexport component App(){frame(skin:A)}",
    );
}

#[test]
fn globals_and_keywords() {
    for decl in [
        r#"extern readonly mode:Choice="mode""#,
        r#"extern readonly mode:Choice?="mode""#,
        "state mode:Choice = .B",
    ] {
        accepts(&format!(
            r#"enum Choice {{A,B}}
{decl}
export component App(b:Bool) {{
    let a = b ? .A : mode
    let m = match b {{true=>.A,false=>mode}}
    let d = b ? .row : .col
    flow(dir:d) {{text(.A == mode && a == m ? "a" : "b")}}
}}"#
        ));
    }
}

#[test]
fn choreography_budget() {
    for n in [127, 128, 129] {
        let variants = (0..n)
            .map(|i| format!("V{i}"))
            .collect::<Vec<_>>()
            .join(",");
        for suffix in ["", "?"] {
            let source = format!(
                r#"enum Mode {{{variants}}}
extern readonly mode:Mode{suffix}="mode"
export component App() {{
    choreography flow(mode) {{ from .V0 -> .V1 {{ &steady {{ transition .opacity duration: 80ms curve: .linear }} }} }}
    frame &steady(opacity:0.5)
}}"#
            );
            if n + suffix.len() <= 128 {
                accepts(&source)
            } else {
                let result = compile(&mut MemoryPackageFs::new(), &source, "");
                assert!(
                    result.diagnostics.iter().any(|d| d.code == "E205"
                        && d.span.is_some_and(|(start, end)| end > start)
                        && d.message.contains("128 states")),
                    "{:?}",
                    result.diagnostics
                );
            }
        }
    }
}

#[test]
fn container_classification() {
    accepts(
        "enum Kind { checked,idle }\nexport component App(k:Kind){col(w:100vw) @container(axis:.inline){frame {when container.w > 30dp && k == .checked {bg:#abc}}}}",
    );
    fails(
        compile(
            &mut MemoryPackageFs::new(),
            "export component App(){col(w:100vw) @container(axis:.inline){when container.w > 30dp {visible:false}}}",
            "",
        ),
        "E304",
    );
}

#[test]
fn slot_reader_requirements_are_independent() {
    use fret_loader::*;
    for guard in [false, true] {
        for wire in [false, true] {
            let source = format!(
                r#"component Area() wraps headless::ScrollArea {{ col {{ slot viewport{} {{ col }} }} }}
export component Main() {{ Area() {{ fill viewport{} {{ row }} }} }}"#,
                if wire {
                    "(wire: headless::ScrollArea::Viewport)"
                } else {
                    ""
                },
                if guard { " when true" } else { "" }
            );
            let source = if wire {
                source
            } else {
                source.replace(" wraps headless::ScrollArea", "")
            };
            let result = compile(&mut MemoryPackageFs::new(), &source, "");
            let bytes = result
                .fretb
                .unwrap_or_else(|| panic!("{:?}", result.diagnostics));
            let verify = |b: &[u8]| {
                verify_fretb_envelope(
                    b,
                    None,
                    &MountProfile::default(),
                    blake3_128_domain,
                    |_, _| false,
                )
                .map(|(h, _)| h.abi_contract.required_features)
            };
            let flags = verify(&bytes).unwrap();
            for (bit, required) in [(ABI_FEAT_GUARDED_FILL, guard), (ABI_FEAT_WIRED_SLOT, wire)] {
                assert_eq!(flags & bit != 0, required);
                if !required {
                    continue;
                }
                let mut bad = bytes.to_vec();
                bad[FRETB_ABI_CONTRACT_OFFSET..FRETB_DIGEST_OFFSET]
                    .copy_from_slice(&AbiContract::with_features(flags & !bit).to_le_bytes());
                let digest = blake3_128_domain(
                    DOMAIN_CONTENT,
                    &bad[..FRETB_DIGEST_OFFSET],
                    &bad[FRETB_HEADER_LEN..],
                );
                bad[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
                assert_eq!(verify(&bad), Err(LoadError::IncompatibleAbiFingerprint));
            }
        }
    }
}
