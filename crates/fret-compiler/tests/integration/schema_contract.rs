use crate::support::{Bundle, compile};
use fret_compiler::{
    CompileOutput, MemoryPackageFs, Severity, blake3_64, compile_package,
    contract::{BUILTIN_PROPERTY_KEYWORDS, COMMON_PROPERTIES},
};
use fret_loader::{
    BundleRole, LEN_TAG_DP, LEN_TAG_PX, NULLABLE_TYPE_BIT, SafeBytes, SectionKind, TY_BOOL_ID,
    TY_COLOR_ID, TY_INT_ID, TY_LENGTH_ID, TY_NULL_LITERAL, TY_RATIO_ID, TY_STRING_ID, TY_U64_ID,
    schema::{
        self, border_edge_record, insets_record, rich_span_fields, split_scope_record,
        text_shadow_record,
    },
};

fn files(source: &str) -> MemoryPackageFs {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        "[package]\nname='ui'\nversion='1.0.0'\nrole='app'\nentry='src/ui.fret'\n",
    );
    fs.insert_text("ui/src/ui.fret", format!("@fret(1)\n{source}"));
    fs
}

fn app(source: &str) -> CompileOutput {
    compile(&files(source), "ui", None)
}

fn reject(source: &str, code: &str, message: &str) {
    let result = compile_package(&files(source), "ui", None, &Default::default());
    assert!(result.fretb.is_none(), "{source}");
    assert!(
        result.diagnostics.iter().any(|issue| {
            issue.severity == Severity::Error
                && issue.code == code
                && issue.message.contains(message)
        }),
        "{source}\n{:#?}",
        result.diagnostics
    );
}

fn bundle(output: &CompileOutput) -> Bundle<'_> {
    Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None)
}

fn constants(output: &CompileOutput) -> Vec<(u16, u64)> {
    let bundle = bundle(output);
    let pool = SafeBytes::new(bundle.require_section(SectionKind::StringAndSymPool));
    let strings = pool.u32_le(0).unwrap() as usize;
    let text_bytes = pool.u32_le(4).unwrap() as usize;
    let locales = pool.u32_le(8).unwrap() as usize;
    let count = pool.u32_le(12).unwrap() as usize;
    let offset = 32 + strings * 8 + text_bytes + locales * 4;
    pool.slice(offset, count * 24)
        .unwrap()
        .as_chunks::<24>()
        .0
        .iter()
        .map(|entry| {
            let entry = SafeBytes::new(entry);
            (entry.u16_le(0).unwrap(), entry.u64_le(8).unwrap())
        })
        .collect()
}

#[test]
fn scroll_query_schema_and_paint_phase_use_the_same_axes() {
    for (axis, name, ty, type_name) in [
        (0, "progress_x", TY_RATIO_ID, "Ratio"),
        (1, "progress_y", TY_RATIO_ID, "Ratio"),
        (0, "can_scroll_x", TY_BOOL_ID, "Bool"),
        (1, "can_scroll_y", TY_BOOL_ID, "Bool"),
    ] {
        let field = schema::AuthoringSchema::query_field(schema::QueryRoot::Scroll, name).unwrap();
        assert_eq!(
            (field.slot(), field.type_id(), field.type_name()),
            (axis, ty, type_name)
        );
    }
    assert!(
        schema::AuthoringSchema::directive("scroll_scope")
            .unwrap()
            .arguments()
            .is_empty()
    );
    let output = app(r##"
        export component Main() {
            stack(@scroll_scope, isolation: .isolate) {
                scroll_view(axis: .y, w: 100dp, h: 80dp) {
                    frame(w: 100dp, h: 240dp, opacity: scroll.progress_y,
                          translate_y: -24dp * scroll.progress_y)
                }
                frame(blend_mode: .dst_in, opacity: 1.0 - scroll.progress_y) {
                    when scroll.can_scroll_y && scroll.progress_y > 0.0 { bg: #fff; scale: 1.0 + scroll.progress_x }
                }
                stack &host @portal_host(space: .local, clip: .panel, modal: .local) { frame }
                frame(opacity: scroll.progress_y) @portal(to: &host)
            }
        }
    "##);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
}

#[test]
fn scroll_progress_cannot_affect_layout_structure_or_measurement() {
    for body in [
        "frame(w: 100dp * scroll.progress_y)",
        "frame { when scroll.progress_y > 0.5 { display: .none } }",
        "frame { when scroll.progress_y > 0.5 { visible: false } }",
        "text(font_size: 12dp * scroll.progress_y)",
        r#"text(text: scroll.progress_y > 0.5 ? "long" : "short")"#,
        "if scroll.progress_y > 0.5 { frame }",
        "match scroll.progress_y > 0.5 { true => { frame }; false => { frame } }",
        "for item in (scroll.progress_y > 0.5 ? [1, 2] : [1]) key item { frame }",
        "frame(w: scroll.can_scroll_x ? 10dp : 20dp)",
        "frame(visible: scroll.can_scroll_y)",
        "if scroll.can_scroll_y { frame }",
        "frame { when scroll.can_scroll_y { overflow_y: .hidden } }",
    ] {
        reject(
            &format!("export component Main() {{ col {{ {body} }} }}"),
            "E205",
            "can only drive paint, composite, transform, or material properties",
        );
    }
    reject(
        "export component Main() { frame(opacity: scroll.foo) }",
        "E202",
        "unknown scroll field",
    );
}

#[test]
fn scroll_bounce_records_are_typed_and_bounded() {
    let config = "{ enabled: true, resistance: ratio(0.4), max_overscroll: 48px, response: 12.0, damping: 1.0 }";
    for value in [config, "null"] {
        app(&format!(
            "export component Main() {{ scroll_view(scroll_bounce: {value}) }}"
        ));
    }
    for (from, to) in [
        ("true", "1"),
        ("ratio(0.4)", "false"),
        ("ratio(0.4)", "ratio(1.1)"),
        ("ratio(0.4)", "ratio(0.25 - 0.5)"),
        ("48px", "-1px"),
        ("48px", "4097px"),
        ("48px", "10%"),
        ("12.0", "0.0"),
        ("12.0", "1001.0"),
        ("1.0", "-1.0"),
        ("1.0", "16.1"),
    ] {
        let value = config.replace(from, to);
        let source = format!("export component Main() {{ scroll_view(scroll_bounce: {value}) }}");
        let result = compile_package(&files(&source), "ui", None, &Default::default());
        assert!(result.fretb.is_none(), "accepted {source}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|issue| issue.severity == Severity::Error),
            "{:#?}",
            result.diagnostics
        );
    }
    reject(
        "export component Main() { scroll_view(scroll_bounce: { enabled: true }) }",
        "E205",
        "missing field",
    );
}

#[test]
fn scroll_bounce_bounds_follow_constants_aliases_and_spreads() {
    let source = |fields: &str| {
        format!(
            "export component Main() {{ let zero = 1.0 - 1.0; let small = 0.00001; let base = {{ enabled: true, resistance: ratio(0.4), max_overscroll: 48px, response: 0.0001, damping: 0.0001 }}; scroll_view(scroll_bounce: {{ ...base, {fields} }}) }}"
        )
    };
    for fields in [
        "damping: 0.0",
        "damping: zero",
        "response: 0.00001",
        "response: small",
        "response: 0.0001 / 10.0",
        "...{ damping: zero }",
    ] {
        reject(&source(fields), "E205", "scroll_bounce");
    }
    for fields in [
        "damping: 0.0001",
        "response: 0.0001",
        "damping: 16.0, response: 1000.0",
    ] {
        app(&source(fields));
    }
}

#[test]
fn scroll_bounce_rejects_dynamic_percent_aliases_and_spreads() {
    let source = |fields: &str| {
        format!(
            r#"
        extern readonly amount: Number = "amount"
        export component Main() {{
            let fraction = pct(amount); let alias = fraction; let patch = {{ max_overscroll: alias }};
            scroll_view(scroll_bounce: {{ enabled: true, resistance: ratio(0.4), response: 10.0, damping: 1.0, {fields} }})
        }}"#
        )
    };
    for fields in [
        "max_overscroll: pct(amount)",
        "max_overscroll: alias",
        "...patch",
    ] {
        reject(&source(fields), "E205", "scroll_bounce");
    }
    app(&source("...patch, max_overscroll: 5dp"));
}

#[test]
fn nested_length_projections_preserve_units() {
    for (bindings, expr) in [
        (
            "let m = { inner: { width: pct(10) } }",
            "m.inner.width < 1dp",
        ),
        ("let m = { inner: { width: 1px } }", "m.inner.width / 1dp"),
        ("let items = [{ width: 1px }]", "items[0].width / 1dp"),
        (
            "let a = { width: pct(10) }; let b = { inner: { ...a } }; let c = b; let d = c.inner",
            "d.width < 1dp",
        ),
    ] {
        reject(
            &format!("export component Main() {{ {bindings}; let value = {expr}; row }}"),
            "E205",
            "Length",
        );
    }
    app(
        "export component Main() { let a = { width: 1px }; let m = { inner: { ...a, width: 2dp } }; let value = m.inner.width / 1dp; row }",
    );
}

#[test]
fn token_length_quotients_check_declared_units() {
    for other in ["1dp", "10%"] {
        reject(
            &format!(
                "tokens Scale as scale {{ width: Length = 4px; other: Length = {other} }}\nexport component App() {{ let result = $scale.width / $scale.other; row }}"
            ),
            "E205",
            "commensurable",
        );
    }
}

#[test]
fn bounce_context_and_large_record_fit_the_dag_budget() {
    let sum = ["n"; 27].join(" + ");
    let record = format!(
        "{{ enabled: true, resistance: 0.4, max_overscroll: 5000dp, response: {sum}, damping: 1.0 }}"
    );
    for expr in [
        format!("clear ? null : {record}"),
        format!("match clear {{ true => null, false => {record} }}"),
        record,
    ] {
        app(&format!(
            "component Area(clear: Bool, n: Number) {{ scroll_view(scroll_bounce: {expr}) }} export component Main() {{ Area(clear: false, n: 1.0) }}"
        ));
    }
}

#[test]
fn flip_accepts_only_node_attachments_with_public_constant_keys() {
    app(r#"
        const selection_key: String = "selection"
        extern readonly duration: Duration = "duration"
        export component Main() {
            col {
                frame(w: 100px, @flip(duration: 160ms))
                frame @flip(duration: 160ms)
                frame @flip(key: selection_key, duration: duration, curve: .linear, mode: .scale)
                frame @flip(key: "selection", duration: 0ms, curve: .ease_out, mode: .redraw)
            }
        }
    "#);
    for (attachment, message) in [
        ("@flip(duration: -1ms)", "finite Duration"),
        ("@flip(duration: 60001ms)", "finite Duration"),
        (
            r#"@flip(key: "", duration: 160ms)"#,
            "non-empty public constant",
        ),
        (
            "@flip(duration: 160ms) @flip(duration: 200ms)",
            "only one @flip",
        ),
    ] {
        reject(
            &format!("export component Main() {{ frame {attachment} }}"),
            "E205",
            message,
        );
    }
    for source in [
        "export component Main() { frame(@flip(duration: 100ms)) @flip(duration: 200ms) }",
        "export component Main() { frame @flip() }",
        "export component Main() { frame @flip(duration: 160ms, mode: .unknown) }",
        "export component Main() { frame @flip(duration: 160ms, duration: 200ms) }",
        "export component Main() { @flip(duration: 160ms) frame }",
        r#"extern readonly key: String = "key"
           export component Main() { frame @flip(key: key, duration: 160ms) }"#,
        "skin Forbidden { @flip(duration: 160ms) } export component Main() { frame }",
    ] {
        let result = compile_package(&files(source), "ui", None, &Default::default());
        assert!(result.fretb.is_none(), "accepted {source}");
    }
}

#[test]
fn flip_curves_require_closed_names_arity_types_and_ranges() {
    for curve in [
        ".unknown",
        "true",
        ".ease(1)",
        ".cubic_bezier(0.2,1,1)",
        ".cubic_bezier(0,1,1.1,0)",
        ".cubic_bezier(0,true,1,0)",
        ".spring(0ms,1)",
        ".spring(1s,0)",
        ".spring(1px,1)",
        ".spring(1)",
        ".steps(0,.end)",
        ".steps(65536,.end)",
        ".steps(2.5,.start)",
        ".steps(4,.other)",
    ] {
        reject(
            &format!("export component Main() {{ frame(@flip(duration: 100ms, curve: {curve})) }}"),
            "E205",
            "curve",
        );
    }
}

#[test]
fn flip_rejects_competing_spatial_channels() {
    for option in [
        "phase: .enter",
        "phase: .exit",
        "iterations: .infinite",
        "reduced_motion: .keep",
    ] {
        for body in [
            "export component Main() { frame(skin: Arrival) @flip(duration: 160ms) }",
            "export component Main() { frame(skin: [Composed]) @flip(duration: 160ms) }",
            "export component Main() { frame(skin: Composed, @flip(duration: 160ms)) }",
            "component Marker() { frame(skin: Composed) } export component Main() { Marker @flip(duration: 160ms) }",
            "component Marker() { frame @flip(duration: 160ms) } export component Main() { Marker(skin: Arrival) }",
        ] {
            reject(
                &format!(
                    r#"keyframes fade {{ from {{ x: 0px }} to {{ x: 10px }} }}
skin Arrival {{ @animation(track: "fade", frames: fade, duration: 160ms, {option}) }}
skin Composed {{ ...Arrival }}
{body}"#
                ),
                "E212",
                "@flip conflicts",
            );
        }
        reject(
            &format!(
                r#"
            keyframes fade {{ from {{ x: 0px }} to {{ x: 10px }} }}
            export component Main() {{
                frame @flip(duration: 160ms)
                    @animation(track: "fade", frames: fade, duration: 160ms, {option})
            }}
        "#
            ),
            "E212",
            "@flip conflicts",
        );
    }
    for body in [
        r#"component Marker() { frame @flip(duration: 160ms) }
            export component Main() { Marker @flip(duration: 160ms) }"#,
        r#"component Marker() { frame @animation(track: "fade", frames: fade, duration: 160ms, phase: .enter) }
            export component Main() { Marker @flip(duration: 160ms) }"#,
        r#"component Marker() { frame @flip(duration: 160ms) }
            export component Main() { Marker @animation(track: "fade", frames: fade, duration: 160ms, phase: .exit) }"#,
    ] {
        let result = compile_package(
            &files(&format!(
                "keyframes fade {{ from {{ x: 0px }} to {{ x: 10px }} }}\n{body}"
            )),
            "ui",
            None,
            &Default::default(),
        );
        assert!(result.fretb.is_none(), "accepted {body}");
        assert!(
            result
                .diagnostics
                .iter()
                .any(|issue| issue.code == "E212" || issue.message.contains("only one @flip")),
            "{:#?}",
            result.diagnostics
        );
    }
    reject(
        r#"extern readonly active: Bool = "active"
            export component Main() {
                frame &marker(w: 20px, h: 4px) @flip(duration: 160ms)
                choreography flow(active) { from true -> false { &marker { transition .x duration: 160ms } } }
            }"#,
        "E212",
        "@flip conflicts with choreography",
    );
}

fn composite_slot_constants(output: &CompileOutput) -> Vec<(u16, u64)> {
    let bundle = bundle(output);
    let consts = constants(output);
    let dag_sec = SafeBytes::new(bundle.require_section(SectionKind::FlatExprDag));
    let dag_count = dag_sec.u32_le(0).unwrap() as usize;
    assert!(dag_count > 0);
    let desc = 16 + (dag_count - 1) * 16;
    let op_off = dag_sec.u32_le(desc).unwrap() as usize;
    let op_len = dag_sec.u16_le(desc + 4).unwrap() as usize;
    let const_base = dag_sec.u32_le(desc + 12).unwrap() as usize;
    let ops_base = 16 + dag_count * 16 + op_off * 8;
    let ops: Vec<(u8, u8, [u16; 3])> = (0..op_len)
        .map(|i| {
            let o = ops_base + i * 8;
            (
                dag_sec.u8_at(o).unwrap(),
                dag_sec.u8_at(o + 1).unwrap(),
                [
                    dag_sec.u16_le(o + 2).unwrap(),
                    dag_sec.u16_le(o + 4).unwrap(),
                    dag_sec.u16_le(o + 6).unwrap(),
                ],
            )
        })
        .collect();
    let reg_const = |reg: usize| -> (u16, u64) {
        let (code, _, args) = ops[reg];
        assert!(
            matches!(
                code,
                fret_loader::OP_CONST_SCALAR | fret_loader::OP_CONST_COLOR
            ),
            "expected constant op at r{reg}, got opcode {code}"
        );
        consts[const_base + usize::from(args[0])]
    };
    let mut comp_reg = ops
        .iter()
        .rposition(|&(code, _, _)| code == fret_loader::OP_MAKE_COMPOSITE)
        .expect("expected OP_MAKE_COMPOSITE in DAG");
    let mut pairs = Vec::new();
    loop {
        let (code, flags, [a, b, c]) = ops[comp_reg];
        assert_eq!(code, fret_loader::OP_MAKE_COMPOSITE);
        match flags & 7 {
            0b000 => break,
            0b010 => {
                pairs.push((c, reg_const(usize::from(b))));
                break;
            }
            0b110 => {
                pairs.push((0, reg_const(usize::from(b))));
                pairs.push((1, reg_const(usize::from(c))));
                break;
            }
            0b011 => {
                pairs.push((c, reg_const(usize::from(b))));
                comp_reg = usize::from(a);
            }
            other => panic!("unexpected OP_MAKE_COMPOSITE reg flags {other:#b}"),
        }
    }
    let len = pairs
        .iter()
        .map(|&(slot, _)| usize::from(slot) + 1)
        .max()
        .unwrap_or(0);
    let mut slots = vec![(0u16, 0u64); len];
    for (slot, val) in pairs {
        slots[usize::from(slot)] = val;
    }
    slots
}

fn length(unit: u32, value: f32) -> (u16, u64) {
    (
        TY_LENGTH_ID,
        (u64::from(unit) << 32) | u64::from(value.to_bits()),
    )
}

fn property(name: &str, value: &str) -> CompileOutput {
    app(&format!(
        "export component App() {{ row(w: 200px, {name}: {value}) }}"
    ))
}

#[test]
fn compiler_keywords_and_capabilities_follow_loader_schema() {
    assert_eq!(COMMON_PROPERTIES, schema::BuiltinProp::COMMON_NAMES);
    for (property, expected) in [
        ("display", schema::DisplayKeyword::NAMES),
        ("direction", schema::DirectionKeyword::NAMES),
        ("fit", schema::FitKeyword::NAMES),
        ("sampling", schema::SamplingKeyword::NAMES),
        ("text_render_mode", schema::TextRenderModeKeyword::NAMES),
        ("text_box_trim", schema::TextBoxTrimKeyword::NAMES),
        ("visible_chars_mode", schema::VisibleCharsModeKeyword::NAMES),
        ("border_style", schema::BorderStyleKeyword::NAMES),
        ("blend_mode", schema::BlendModeKeyword::NAMES),
    ] {
        assert_eq!(
            BUILTIN_PROPERTY_KEYWORDS
                .iter()
                .find(|(name, _)| *name == property)
                .unwrap()
                .1,
            expected
        );
    }
    for property in schema::AnimProp::ALL {
        app(&format!(
            "export component App() {{ row @transition(prop: .{}, duration: 100ms) }}",
            property.as_str()
        ));
    }
    reject(
        "export component App() { row @transition(prop: .row_gap, duration: 100ms) }",
        "E212",
        "animat",
    );
    for (property, value, capability) in [
        ("tint", "#abcdef", "Paint"),
        ("origin_x", "0.5", "Transform"),
        ("origin_y", "0.5", "Transform"),
        ("mirror_rtl", "true", "Transform"),
        ("inset", "2dp", "Layout"),
        ("inset_top", "2dp", "Layout"),
        ("row_gap", "2dp", "Layout"),
        ("column_gap", "2dp", "Layout"),
        ("border", "{ color: #abcdef }", "Paint"),
        ("border", "{ width: 2dp }", "Layout"),
    ] {
        let source = |cap: &str| {
            format!(
                "component Child() {{ row as export part surface: Skin<{cap}> }}\nexport component App() {{ Child() {{ override part surface {{ {property}: {value} }} }} }}"
            )
        };
        app(&source(capability));
        reject(&source("Typography"), "E412", "capabilit");
    }
}

#[test]
fn inset_aliases_conflict_only_within_direct_segments() {
    for value in [
        "{ left: 2dp, start: 3dp }",
        "{ ...base, right: 1dp, end: 2dp }",
    ] {
        reject(
            &format!("export component Main() {{ let base = {{ x: 2dp }}; row(pad: {value}) }}"),
            "E205",
            "ambiguous",
        );
    }
    for value in [
        "{ start: 1dp, ...base, left: 2dp }",
        "{ x: 1dp, ...base, x: 2dp }",
    ] {
        app(&format!(
            "export component Main() {{ let base = {{ start: 2dp }}; row(pad: {value}) }}"
        ));
    }
}

#[test]
fn inset_literals_use_four_slots_with_aliases_and_zero_defaults() {
    use insets_record::*;
    let mut expected = [length(LEN_TAG_PX, 0.0); 4];
    expected[TOP] = length(LEN_TAG_DP, 8.0);
    for value in ["{ top: 8dp }", "2px"] {
        reject(
            &format!("export component Main() {{ row(padding: {value}) }}"),
            "E205",
            "pad",
        );
    }
    for name in ["pad", "margin", "inset", "hit_slop"] {
        assert_eq!(
            composite_slot_constants(&property(name, "{ top: 8dp }")),
            expected,
            "{name}"
        );
        assert!(
            constants(&property(name, "2px")).ends_with(&[length(LEN_TAG_PX, 2.0)]),
            "{name}"
        );
    }
    expected[BOTTOM] = length(LEN_TAG_DP, 2.0);
    expected[END] = length(LEN_TAG_DP, 3.0);
    expected[START] = length(LEN_TAG_DP, 4.0);
    assert_eq!(
        composite_slot_constants(&property(
            "inset",
            "{ y: 2dp, right: 3dp, top: 8dp, left: 4dp }"
        )),
        expected
    );
    expected[START] = expected[END];
    expected[TOP] = expected[BOTTOM];
    assert_eq!(
        composite_slot_constants(&property("inset", "{ y: 2dp, x: 3dp }")),
        expected
    );
    reject(
        "export component App() { row(inset: { center: 1dp }) }",
        "E205",
        "unknown record field `center`",
    );
}

#[test]
fn shadow_split_and_border_literals_emit_canonical_slots() {
    let mut shadow = [(TY_COLOR_ID, 0); 4];
    shadow[text_shadow_record::BLUR_4] = length(LEN_TAG_PX, 0.0);
    shadow[text_shadow_record::X_4] = length(LEN_TAG_DP, 1.0);
    shadow[text_shadow_record::Y_4] = length(LEN_TAG_DP, 2.0);
    for offsets in ["x: 1dp, y: 2dp", "offset_y: 2dp, offset_x: 1dp"] {
        assert_eq!(
            composite_slot_constants(&property(
                "text_shadow",
                &format!("{{ color: #000, {offsets} }}")
            )),
            shadow
        );
    }
    let mut split = [length(LEN_TAG_PX, 0.0); split_scope_record::CANONICAL_LEN];
    split[split_scope_record::MAX_SPLIT] = length(LEN_TAG_PX, f32::MAX);
    split[split_scope_record::RATIO] = (TY_RATIO_ID, 0.25_f64.to_bits());
    assert_eq!(
        composite_slot_constants(&property("split_scope", "{ ratio: 25% }")),
        split
    );
    split[split_scope_record::MIN_SPLIT] = length(LEN_TAG_DP, 2.0);
    split[split_scope_record::MAX_SPLIT] = length(LEN_TAG_DP, 90.0);
    split[split_scope_record::MIN_FIELD] = length(LEN_TAG_DP, 5.0);
    split[split_scope_record::LEAF_MIN] = length(LEN_TAG_DP, 6.0);
    for value in [
        "{ min: 2dp, max: 90dp, min_field: 5dp, leaf_min: 6dp, ratio: 25% }",
        "{ max_split: 90dp, ratio: 25%, min_split: 2dp, leaf_min: 6dp, min_field: 5dp }",
    ] {
        assert_eq!(
            composite_slot_constants(&property("split_scope", value)),
            split
        );
    }

    let mut border = [(TY_NULL_LITERAL, 0); border_edge_record::CANONICAL_LEN];
    border[border_edge_record::STYLE] = (TY_U64_ID, blake3_64(b"dashed"));
    border[border_edge_record::WIDTH] = length(LEN_TAG_DP, 2.0);
    for name in [
        "border",
        "border_start",
        "border_end",
        "border_top",
        "border_bottom",
    ] {
        assert_eq!(
            composite_slot_constants(&property(name, "{ width: 2dp, style: .dashed }")),
            border,
            "{name}"
        );
    }
}

#[test]
fn mod_text_shadow_bounds_cover_both_offset_spellings() {
    let mut fs =
        files("export component App() { text(\"text\") as export part label: Skin<Typography> }");
    fs.insert_text("mod/fret.toml", "[package]\nname='shadow'\nversion='1.0.0'\nrole='mod'\nentry='src/mod.fret'\n[mod]\ntarget='ui'\ntarget_version='>=1.0, <2.0'\n");
    for (x, y) in [("x", "y"), ("offset_x", "offset_y")] {
        for (offset, bounded) in [(8, true), (9, false)] {
            fs.insert_text("mod/src/mod.fret", format!("@fret(1)\n@mod override App {{ part label {{ text_shadow: {{ color: #000, {x}: {offset}dp, {y}: -{offset}dp }} }} }}"));
            let output = compile_package(&fs, "mod", None, &Default::default());
            if bounded {
                assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
            } else {
                assert!(output.fretb.is_none(), "{x}, {y}");
                assert!(
                    output.diagnostics.iter().any(|issue| {
                        issue.code == "E613" && issue.message.contains("`text_shadow` exceeds")
                    }),
                    "{:#?}",
                    output.diagnostics
                );
            }
        }
    }
}

#[test]
fn rich_span_has_a_fixed_nullable_style_tuple() {
    let output = app(
        r#"export component App() { rich_text(rich([span("Ready", letter_spacing: 2px, font_weight: 600, font_numeric: .tabular)])) }"#,
    );
    let mut style = [(TY_NULL_LITERAL, 0); rich_span_fields::CANONICAL_LEN];
    style[rich_span_fields::FONT_WEIGHT] = (TY_INT_ID, 600);
    style[rich_span_fields::FONT_NUMERIC] = (TY_U64_ID, blake3_64(b"tabular"));
    style[rich_span_fields::LETTER_SPACING] = length(LEN_TAG_PX, 2.0);
    assert_eq!(composite_slot_constants(&output), style);
    assert!(output.host_types.nominal.values().any(|ty| {
        ty.members().iter().map(|(_, ty)| *ty).eq([
            TY_COLOR_ID,
            TY_STRING_ID,
            TY_U64_ID,
            TY_LENGTH_ID,
            TY_U64_ID,
            TY_INT_ID,
            TY_STRING_ID,
            TY_LENGTH_ID,
        ]
        .map(|ty| Some(ty | NULLABLE_TYPE_BIT)))
    }));
    reject(
        r#"export component App() { rich_text(rich([span("Ready", font_weigth: 600)])) }"#,
        "E205",
        "unknown span field `font_weigth`",
    );
}

#[test]
fn percent_literals_get_scalar_or_length_context() {
    app(r#"
export component App(amount: Ratio?, shown: Bool) {
    row(opacity: shown ? 50% : 0.2, visible_ratio: amount, transform: { pivot: (50%, 75%) }) {
        sprite(radial_fill: 35%, pivot: (25%, 50%))
        row(inset: 5%, inset_start: 1%, inset_end: 2%, inset_top: 3%, inset_bottom: 4%,
            margin_start: 1%, margin_end: 2%, margin_top: 3%, margin_bottom: 4%, row_gap: 5%, column_gap: 6%,
            border_width: 0, border_x_width: 0, border_y_width: 0, border_start_width: 0, border_end_width: 0,
            border_left_width: 0, border_right_width: 0, border_top_width: 0, border_bottom_width: 0,
            radius_top_start: 1%, radius_top_end: 2%, radius_bottom_start: 3%, radius_bottom_end: 4%)
    }
}
"#);
    for source in [
        "export component App() { text(\"abc\", letter_spacing: 20%) }",
        "export component App() { let x: NonPercentLength = 20%; row(w: x) }",
        "type Measure = NonPercentLength\nexport component App(x: Measure = 20%) { row(w: x) }",
        "struct Measure { len: NonPercentLength }\nexport component App() { let m: Measure = { len: 20% }; row(w: m.len) }",
    ] {
        reject(source, "E205", "NonPercentLength");
    }
}

#[test]
fn gradient_keywords_emit_in_signature_order() {
    let stops = "[(#fff, 0%), (#000, 100%)]";
    for (named, positional) in [
        (
            format!("radial_gradient(center: (25%, 50%), stops: {stops})"),
            format!("radial_gradient({stops}, (25%, 50%))"),
        ),
        (
            format!("conic_gradient(center: (25%, 50%), from: 15deg, stops: {stops})"),
            format!("conic_gradient({stops}, 15deg, (25%, 50%))"),
        ),
        (
            format!("conic_gradient(center: (25%, 50%), stops: {stops})"),
            format!("conic_gradient({stops}, (25%, 50%))"),
        ),
    ] {
        let named = property("bg", &named);
        let positional = property("bg", &positional);
        assert_eq!(constants(&named), constants(&positional));
        assert_eq!(
            bundle(&named).require_section(SectionKind::FlatExprDag),
            bundle(&positional).require_section(SectionKind::FlatExprDag)
        );
    }
}

#[test]
fn smooth_corners_and_gradient_paints_use_bounded_nullable_types() {
    let stops = "[(#369, 0%), (#fed, 100%)]";
    for gradient in [
        format!("linear_gradient(20deg, {stops})"),
        format!("radial_gradient({stops}, (25%, 50%))"),
        format!("conic_gradient({stops}, 45deg, (50%, 75%))"),
        "linear_gradient(90deg, [(.transparent, 0%), (#ffffff, 100%)])".into(),
        "radial_gradient([(.transparent, 0.0), (#112233, 1.0)])".into(),
        "conic_gradient([(.transparent, 0%), (#ffffff, 100%)], 0deg, (50%, 50%))".into(),
    ] {
        app(&format!(
            "export component App() {{ frame(corner_smoothing: 60%, border_gradient: {gradient}) {{ text(\"Wave\", text_gradient: {gradient}) }} }}"
        ));
    }
    app(
        "export component App() { frame(bg: with_alpha(.transparent, 0.5), border_color: mix_color(.transparent, #ffffff, 0.5)) }",
    );
    for invalid_inherit in [
        "frame(bg: with_alpha(.inherit, 0.5))",
        "frame(bg: mix_color(.inherit, #ffffff, 0.5))",
        "frame(bg: linear_gradient(90deg, [(.inherit, 0%), (#ffffff, 100%)]))",
        "frame(bg: radial_gradient([(.inherit, 0%), (#ffffff, 100%)]))",
        "frame(bg: conic_gradient([(.inherit, 0%), (#ffffff, 100%)]))",
    ] {
        reject(
            &format!("export component App() {{ {invalid_inherit} }}"),
            "E205",
            ".inherit",
        );
    }
    for value in ["0.0", "1.0", "0%", "100%"] {
        property("corner_smoothing", value);
    }
    for (name, value, code) in [
        ("corner_smoothing", "1.001", "E205"),
        ("corner_smoothing", "101%", "E214"),
        ("corner_smoothing", "-0.1", "E205"),
        ("corner_smoothing", "2dp", "E205"),
        ("corner_smoothing", "null", "E205"),
        ("text_gradient", "#fff", "E205"),
        ("border_gradient", "3", "E205"),
        (
            "border_gradient",
            "linear_gradient(0deg, [(#fff, 0%), (#000, 101%)])",
            "E214",
        ),
    ] {
        reject(
            &format!("export component App() {{ frame({name}: {value}) }}"),
            code,
            "",
        );
    }
    for name in ["text_gradient", "border_gradient"] {
        property(name, "null");
        for stop_count in [1, 9] {
            let stops = vec!["(#fff, 0%)"; stop_count].join(", ");
            reject(
                &format!(
                    "export component App() {{ frame({name}: linear_gradient(0deg, [{stops}])) }}"
                ),
                "E205",
                "2 to 8 stops",
            );
        }
    }
}

#[test]
fn mod_gradient_paints_require_their_declared_capabilities_and_stop_limit() {
    let mut fs = files(
        "export component App() { row { text(\"Wave\") as export part heading: Skin<Typography>; frame as export part panel: Skin<Paint> } }",
    );
    fs.insert_text("mod/fret.toml", "[package]\nname='patch'\nversion='1.0.0'\nrole='mod'\nentry='src/mod.fret'\n[mod]\ntarget='ui'\ntarget_version='>=1.0, <2.0'\n");
    for (part, name, value, error) in [
        ("panel", "corner_smoothing", "0.6", None),
        ("heading", "corner_smoothing", "0.6", Some("E412")),
        ("panel", "corner_smoothing", "2.0", Some("E205")),
        ("panel", "border_gradient", "null", None),
        ("heading", "text_gradient", "null", None),
        ("heading", "border_gradient", "null", Some("E412")),
        ("panel", "text_gradient", "null", Some("E412")),
    ] {
        fs.insert_text(
            "mod/src/mod.fret",
            format!("@fret(1)\n@mod override App {{ part {part} {{ {name}: {value}; }} }}"),
        );
        let output = compile_package(&fs, "mod", None, &Default::default());
        assert_eq!(
            output.fretb.is_some(),
            error.is_none(),
            "{name}: {:#?}",
            output.diagnostics
        );
        if let Some(code) = error {
            assert!(
                output.diagnostics.iter().any(|issue| issue.code == code),
                "{:#?}",
                output.diagnostics
            );
        }
    }
    for (part, property) in [("panel", "border_gradient"), ("heading", "text_gradient")] {
        for count in [8, 9] {
            let stops = (0..count)
                .map(|i| format!("(#369, {}%)", 10 * i))
                .collect::<Vec<_>>()
                .join(", ");
            fs.insert_text("mod/src/mod.fret", format!("@fret(1)\n@mod override App {{ part {part} {{ {property}: conic_gradient([{stops}]); }} }}"));
            let output = compile_package(&fs, "mod", None, &Default::default());
            assert_eq!(
                output.fretb.is_some(),
                count == 8,
                "{property}: {:#?}",
                output.diagnostics
            );
        }
    }
}

#[test]
fn closed_style_and_directive_domains_reject_strings_numbers_and_unknown_cases() {
    for property in [
        r#"display: "none""#,
        "display: 2",
        "display: .missing",
        r#"font_style: "italic""#,
        "sampling: .missing",
    ] {
        reject(
            &format!("export component App() {{ row({property}) }}"),
            "E205",
            "",
        );
    }
    app(
        r#"export component App() { sprite(nine_slice_x: "tile-fit", cursor: "pointer", sampling: .nearest) }"#,
    );
    let check = |directive: &str| {
        format!(
            "keyframes pulse {{ to {{ opacity: 0.5; }} }}\nexport component App() {{ row {{ frame &host @portal_host(space: .surface, clip: .viewport, modal: .viewport); row {directive}; }} }}"
        )
    };
    for (directive, arg) in [
        ("@container(axis: \"size\")", "axis"),
        (
            "@portal_host(space: .missing, clip: .viewport, modal: .viewport)",
            "space",
        ),
        (
            "@portal_host(space: .surface, clip: 3, modal: .viewport)",
            "clip",
        ),
        (
            "@portal_host(space: .surface, clip: .viewport, modal: .missing)",
            "modal",
        ),
        (
            "@portal(to: &host) @anchor_to(&host, placement: .missing)",
            "placement",
        ),
        (
            "@portal(to: &host) @anchor_to(&host, collision: .missing)",
            "collision",
        ),
        (
            "@portal(to: &host) @anchor_to(&host, behind: .missing)",
            "behind",
        ),
        (
            "@portal(to: &host) @anchor_to(&host, offscreen: .missing)",
            "offscreen",
        ),
        ("@focus(scope: .missing)", "scope"),
        ("@focus(unavailable: .missing)", "unavailable"),
        (
            r#"@animation(frames: pulse, duration: 100ms, track: "entry", phase: .missing)"#,
            "phase",
        ),
        (
            r#"@animation(frames: pulse, duration: 100ms, track: "entry", fill: .missing)"#,
            "fill",
        ),
        (
            r#"@animation(frames: pulse, duration: 100ms, track: "entry", reduced_motion: .missing)"#,
            "reduced_motion",
        ),
    ] {
        reject(&check(directive), "E205", arg);
    }
    reject(
        r#"action toggle()
keymap Keys { @shortcut("Ctrl+T", toggle, route: .missing); }
export component App() { row }
"#,
        "E205",
        "route",
    );
    app(r#"
action inspect()
keymap Keys { @shortcut("F2", inspect, route: .hover_then_focus); }
export component App() {
    row &host @portal_host(space: .local, clip: .surface, modal: .none) {
        row @focus(scope: .roving, unavailable: .block)
        row @portal(to: &host) @anchor_to(&host, offscreen: .clamp_ellipse)
    }
}
"#);
    let container = app(
        "export component App() { col(w: 200dp, h: 200dp) @container(axis: .size) { row { when container.h >= 100dp { gap: 4dp; } } } }",
    );
    assert!(constants(&container).contains(&(TY_U64_ID, blake3_64(b"both"))));
}

#[test]
fn anchor_options_use_typed_lengths_flags_and_closed_keywords() {
    let source = |options: &str| {
        format!(
            "export component App() {{ row &host @portal_host(space: .surface, clip: .surface, modal: .none) {{ frame &target; frame @portal(to: &host) @anchor_to(&target, {options}) }} }}"
        )
    };
    let output = app(&source(
        "gap: 5dp, cross_offset: -2dp, margin: 4px, size: [(.match_anchor_width), ((.fit_main))], fallback: .best_fit, limit_shift: true, hide_when_clipped: .report",
    ));
    let constants = constants(&output);
    assert!(constants.contains(&length(LEN_TAG_DP, 5.0)));
    assert!(constants.contains(&length(LEN_TAG_PX, 4.0)));
    assert!(constants.contains(&(
        TY_U64_ID,
        schema::AnchorSizeKeyword::MatchAnchorWidth.flags()
            | schema::AnchorSizeKeyword::FitMain.flags()
    )));
    for value in ["best_fit", "report"] {
        assert!(constants.contains(&(TY_U64_ID, blake3_64(value.as_bytes()))));
    }
    for options in [
        "gap: true",
        "cross_offset: 5ms",
        "margin: \"roomy\"",
        "margin: { top: 4dp }",
        "limit_shift: 3",
        "size: .missing",
        "size: [.intrinsic, .fit_main]",
        "size: [.match_anchor_width, .min_anchor_width]",
        "fallback: .shift",
        "hide_when_clipped: .hide",
    ] {
        reject(&source(options), "E205", "");
    }
}

#[test]
fn accessibility_preferences_are_argumentless_skin_guards() {
    app(r#"
skin Contrast {
    when .high_contrast { bg: #fff }
    when .high_contrast && !.reduced_motion { opacity: 0.9 }
}
export component App() { frame(skin: Contrast) }
"#);
    reject(
        "export component App() { state enabled: Bool = .high_contrast; frame(visible: enabled) }",
        "E211",
        "when",
    );
    reject(
        "skin Contrast { when .reduced_motion(true) { opacity: 1.0 } }\nexport component App() { frame(skin: Contrast) }",
        "E211",
        "argumentless",
    );
}

#[test]
fn pseudo_states_outside_when_fail_with_e211_before_abi_emission() {
    // Handle pseudo-state in inline property ternary (both app and library must fail with E211,
    // never reaching opaque ABI E608).
    let handle_prop_src = r#"
export component NavTab(label: String = "Inbox") wraps headless::Tabs::Tab {
    col &nav_item(item_key: 1) {
        text(label, font_weight: &nav_item.selected ? 600 : 500)
    }
}
"#;
    reject(handle_prop_src, "E211", "&nav_item.selected");
    let mut lib_fs = MemoryPackageFs::new();
    lib_fs.insert_text(
        "demo_lib/fret.toml",
        "[package]\nname='demo_lib'\nversion='0.1.0'\nrole='library'\nentry='src/lib.fret'\n",
    );
    lib_fs.insert_text(
        "demo_lib/src/lib.fret",
        format!("@fret(1)\n{handle_prop_src}"),
    );
    let lib_result = compile_package(&lib_fs, "demo_lib", None, &Default::default());
    assert!(
        lib_result.diagnostics.iter().any(|d| {
            d.severity == Severity::Error
                && d.code == "E211"
                && d.span.is_some()
                && d.suggestion.is_some()
        }),
        "expected spanned E211 with suggestion on library package, got: {:#?}",
        lib_result.diagnostics
    );

    // Handle pseudo-state in a local let binding.
    reject(
        r#"
export component App() {
    button &btn {
        let active: Bool = &btn.pressed
        text("Go", font_weight: active ? 600 : 400)
    }
}
"#,
        "E211",
        "&btn.pressed",
    );

    // State-scope pseudo-state in a property expression outside `when`.
    reject(
        r#"
export component App() {
    row @state_scope(panel) {
        text("Panel", opacity: scope::panel.hover ? 0.8 : 1.0)
    }
}
"#,
        "E211",
        "scope::panel.hover",
    );

    // State-scope pseudo-state in a local let binding outside `when`.
    reject(
        r#"
export component App() {
    row @state_scope(panel) {
        let hovered: Bool = scope::panel.hover
        text("Panel", opacity: hovered ? 0.8 : 1.0)
    }
}
"#,
        "E211",
        "scope::panel.hover",
    );

    // Bare pseudo-states in general Bool positions outside `when` (not skin call arguments).
    reject(
        "export component App() { state hovered: Bool = .hover; frame(visible: hovered) }",
        "E211",
        ".hover",
    );
    reject(
        "export component App() { button { text(\"Go\", font_weight: .selected ? 600 : 400) } }",
        "E211",
        ".selected",
    );
    reject(
        "export component App() { row { text(\"Dir\", visible: !.rtl) } }",
        "E211",
        ".rtl",
    );

    // Valid uses remain accepted: `when` guards, skin call arguments, `@visual_from`,
    // `Direction` enum `.rtl`, and explicit component `out` ports sharing a pseudo-state name.
    app(r#"
skin HoverFlag(active: Bool = false) {
    when active { opacity: 0.85 }
}
component ToggleCard() {
    state is_selected: Bool = true
    out selected: Bool = is_selected
    frame(w: 20dp, h: 20dp)
}
export component App(is_rtl: Bool = false) {
    col &root(direction: is_rtl ? .rtl : .ltr, skin: HoverFlag(.hover)) @state_scope(panel) {
        ToggleCard &card()
        let selected_out: Bool = &card.selected
        text("Out", font_weight: selected_out ? 600 : 400)
        text("Guard") {
            when &root.hover { opacity: 0.9 }
            when scope::panel.focused { opacity: 0.8 }
        }
        text("Projected") @visual_from(&root, .selected) {
            when .selected { font_weight: 600 }
        }
    }
}
"#);
}

#[test]
fn built_in_controllers_publish_typed_props_outputs_and_events() {
    app(r#"
export component App() {
    event selection(Int?)
    event selections(List<String>)
    out meter_value: Number = &reading.value
    out number: Number = &drag.value
    out opened: Bool = &select.open || &combo.open || &auto.open || &palette.open
    col {
        meter &reading(value: 2, minimum: 0, maximum: 10)
        drag_number &drag(minimum: 0.0, maximum: 10.0) { row @wire(headless::DragNumber::Input) }
        slider(minimum: 0, maximum: 10) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
        tree_view(external_drop_kind: 42) { row @wire(headless::TreeView::Content) }
        select &select { row @wire(headless::Select::Trigger); row @wire(headless::Select::Content) }
        combobox &combo { row @wire(headless::Combobox::Input); row @wire(headless::Combobox::Content) }
        autocomplete &auto { row @wire(headless::Autocomplete::Input); row @wire(headless::Autocomplete::Content) }
        command_palette &palette { row @wire(headless::CommandPalette::Content); row @wire(headless::CommandPalette::Input) }
        menu(arg: "test", close_on_select: true) { row @wire(headless::Menu::Content); menu_item(arg: 1) }
        button(arg: true) { on press => {} }
        hold_button(arg: "hold") { on press => {}; row @wire(headless::HoldButton::Trigger) }
        typewriter { on complete => {}; on advance => {} }
        accordion(multiple: false) {
            on change(key: selected) => emit self::selection(selected)
            row(item_key: 3) @wire(headless::Accordion::Trigger) as part trigger
            row(item_key: 3) @wire(headless::Accordion::Content) as part content
        }
        accordion(multiple: true) {
            on change(keys: selected) => emit self::selections(selected)
            row(item_key: "row") @wire(headless::Accordion::Trigger) as part trigger
            row(item_key: "row") @wire(headless::Accordion::Content) as part content
        }
    }
}
"#);
    for (node, error) in [
        (r#"meter(maximum: "10")"#, "maximum"),
        ("tree_view(external_drop_kind: 1.5)", "external_drop_kind"),
        ("menu(close_on_select: 1)", "close_on_select"),
        ("button { on press(value) => {} }", "payload field"),
        ("typewriter { on advance(value) => {} }", "payload field"),
    ] {
        reject(
            &format!("export component App() {{ {node} }}"),
            "E205",
            error,
        );
    }
}

#[test]
fn host_bus_keeps_distinct_wraps_of_the_same_controller() {
    let output = app(r#"
component First(inout value: Number) wraps headless::Slider { row(value <=> value) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) } }
component Second(inout value: Number) wraps headless::Slider { row(value <=> value) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) } }
component Third() wraps headless::Slider { row { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) } }
export component App() {
    state value: Number = 1.0
    col { First(value <=> value); Second(value <=> value); Third() }
}
"#);
    let bundle = bundle(&output);
    let bus = bundle.host_bus();
    assert_eq!(bus.header.control_wrap_count, 3);
    let wraps: Vec<_> = (0..3).map(|i| bus.control_wrap(i).unwrap()).collect();
    let hashes: std::collections::BTreeSet<_> = wraps
        .iter()
        .map(|wrap| wrap.controller_tag_hash())
        .collect();
    assert_eq!(hashes.len(), 3);
    assert!(hashes.contains(&blake3_64(b"headless::Slider")));
    assert_eq!(
        wraps
            .iter()
            .map(|wrap| wrap.protocol_hash())
            .collect::<std::collections::BTreeSet<_>>()
            .len(),
        2
    );
}

#[test]
fn layer_modes_and_shorthand_use_closed_keyword_domains() {
    for keyword in [
        "src_over",
        "dst_in",
        "dst_out",
        "src_in",
        "difference",
        "exclusion",
    ] {
        let output = property("blend_mode", &format!(".{keyword}"));
        assert!(constants(&output).contains(&(TY_U64_ID, blake3_64(keyword.as_bytes()))));
    }
    for keyword in ["none", "clip", "invert"] {
        let output = property("mask", &format!(".{keyword}"));
        assert!(constants(&output).contains(&(TY_U64_ID, blake3_64(keyword.as_bytes()))));
    }
    app("export component App() { frame(mask: .none, blend_mode: .difference) }");
    for source in [
        "export component App() { frame(mask: .invert, blend_mode: .src_over) }",
        "export component App() { frame(mask: .clip) { when .hover { blend_mode: .screen } } }",
        "export component App() { frame(blend_mode: .screen) { when .hover { mask: .clip } } }",
        "skin A { when .hover { mask: .clip; blend_mode: .src_over; } }\nexport component App() { frame(skin: A) }",
    ] {
        reject(source, "E205", "mask conflicts with an explicit blend_mode");
    }
    reject(
        "export component App() { frame(mask: .dst_out) }",
        "E205",
        "mask",
    );
}

#[test]
fn component_parameters_can_share_compositing_property_names() {
    app(r#"
component Label(mask: String, blend_mode: String) { text(mask) }
export component App() { Label(mask: "Soft", blend_mode: "Preview") }
"#);
}

#[test]
fn drop_shadow_is_a_nullable_canonical_record() {
    let slots = composite_slot_constants(&property(
        "drop_shadow",
        "{ y: -4px, blur: 2px, color: #369 }",
    ));
    assert_eq!(slots.len(), 4);
    assert_eq!(slots[text_shadow_record::BLUR_4], length(LEN_TAG_PX, 2.0));
    assert_eq!(slots[text_shadow_record::COLOR_4].0, TY_COLOR_ID);
    assert_eq!(slots[text_shadow_record::X_4], length(LEN_TAG_PX, 0.0));
    assert_eq!(slots[text_shadow_record::Y_4], length(LEN_TAG_PX, -4.0));
    property("drop_shadow", "null");
    property("drop_shadow", "{}");
    property("filter_blur", "4dp");
    reject(
        "export component App() { frame(drop_shadow: { spread: 4dp }) }",
        "E205",
        "unknown record field",
    );
    reject(
        "export component App() { frame(drop_shadow: true) }",
        "E205",
        "expression type does not match its destination",
    );
}

#[test]
fn mod_layer_effects_enforce_capabilities_and_bounds() {
    let mut fs = files(
        "export component App() { col { frame as export part paint: Skin<Paint>; frame as export part composite: Skin<Composite> } }",
    );
    fs.insert_text("mod/fret.toml", "[package]\nname='shadow'\nversion='1.0.0'\nrole='mod'\nentry='src/mod.fret'\n[mod]\ntarget='ui'\ntarget_version='>=1.0, <2.0'\n");
    for (part, style, bounds_error) in [
        ("composite", "filter_blur: 64dp", false),
        (
            "composite",
            "drop_shadow: { x: 32dp, y: -32dp, blur: 64dp }",
            false,
        ),
        ("composite", "mask: .invert", false),
        ("composite", "filter_blur: 65dp", true),
        ("composite", "drop_shadow: { x: 33dp }", true),
        ("composite", "drop_shadow: { y: -33dp }", true),
        ("composite", "drop_shadow: { blur: 65dp }", true),
        ("paint", "mask: .invert", false),
        ("paint", "filter_blur: 1dp", false),
        ("paint", "drop_shadow: { x: 1dp }", false),
    ] {
        fs.insert_text(
            "mod/src/mod.fret",
            format!("@fret(1)\n@mod override App {{ part {part} {{ {style}; }} }}"),
        );
        let output = compile_package(&fs, "mod", None, &Default::default());
        assert_eq!(
            output.fretb.is_some(),
            part == "composite" && !bounds_error,
            "{style}: {:#?}",
            output.diagnostics
        );
        if bounds_error {
            assert!(output.diagnostics.iter().any(|issue| issue.code == "E613"));
        }
    }
}

#[test]
fn flip_composes_with_paint_channels() {
    for prop in ["opacity", "bg", "border_color", "color"] {
        let (a, b) = if prop == "opacity" {
            ("0", "1")
        } else {
            ("#000", "#fff")
        };
        let source = format!(
            r#"keyframes fade {{ from {{ {prop}: {a} }} to {{ {prop}: {b} }} }}
            export component Main() {{ frame @flip(duration: 160ms) @animation(track: "in", frames: fade, duration: 120ms, phase: .enter) @animation(track: "out", frames: fade, duration: 120ms, phase: .exit) }}"#
        );
        let result = compile_package(&files(&source), "ui", None, &Default::default());
        assert!(result.fretb.is_some(), "{source} {:?}", result.diagnostics);
    }
}

#[test]
fn flip_checks_only_spatial_writers_on_the_same_handle() {
    let source = r#"extern readonly active: Bool = "active"
        keyframes fade { from { opacity: 0 } to { opacity: 1 } }
        export component Main() {
            row {
                frame &marker @flip(duration: 160ms) @transition(prop: .bg, duration: 100ms)
                frame &other
            }
            choreography flow(active) { from true -> false {
                &marker { play fade duration: 100ms curve: .linear phase: .enter }
                &other { transition .x duration: 160ms }
            } }
        }"#;
    let output = compile_package(&files(source), "ui", None, &Default::default());
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    reject(
        &source.replace("prop: .bg", "prop: .scale"),
        "E212",
        "@flip conflicts",
    );
    reject(
        &source.replace("opacity: 0", "x: 0px"),
        "E212",
        "@flip conflicts with choreography",
    );
}

#[test]
fn flip_and_choreography_share_component_root_ownership() {
    for track in [
        "transition .x duration: 160ms",
        "transition .scale duration: 160ms",
        "play slide duration: 100ms curve: .linear phase: .enter",
    ] {
        for nested in [false, true] {
            let root = if nested { "Wrapper" } else { "Leaf" };
            let source = format!(
                r#"extern readonly active: Bool = "active"
keyframes slide {{ from {{ x: 0px }} to {{ x: 20px }} }}
component Leaf() {{
    frame &inner
    choreography flow(active) {{ from true -> false {{ &inner {{ {track} }} }} }}
}}
component Wrapper() {{ Leaf() }}
export component Main() {{ {root}() @flip(duration: 100ms) }}"#
            );
            reject(&source, "E212", "@flip conflicts with choreography");
            let reverse = format!(
                r#"extern readonly active: Bool = "active"
keyframes slide {{ from {{ x: 0px }} to {{ x: 20px }} }}
component Leaf() {{ frame @flip(duration: 100ms) }}
component Wrapper() {{ Leaf() }}
export component Main() {{
    {root} &outer()
    choreography flow(active) {{ from true -> false {{ &outer {{ {track} }} }} }}
}}"#
            );
            reject(&reverse, "E212", "@flip conflicts with choreography");
        }
    }
}

#[test]
fn forwarded_flip_checks_deep_component_roots() {
    use std::fmt::Write;
    let mut source = String::from(
        r#"extern readonly active: Bool = "active"
component Layer0() {
    frame &inner
    choreography flow(active) { from true -> false { &inner { transition .x duration: 160ms } } }
}
"#,
    );
    for depth in 1..=40 {
        writeln!(
            source,
            "component Layer{depth}() {{ Layer{}() }}",
            depth - 1
        )
        .unwrap();
    }
    source.push_str("export component Main() { Layer40() @flip(duration: 100ms) }");
    reject(&source, "E212", "@flip conflicts with choreography");
}

#[test]
fn spatial_writers_are_indexed_across_many_named_siblings() {
    use std::fmt::Write;
    let mut source = String::from(
        r#"extern readonly active: Bool = "active"
keyframes slide { from { x: 0px } to { x: 16px } }
export component Main() { col {
"#,
    );
    for i in 0..1024 {
        writeln!(source, "frame &item{i}").unwrap();
    }
    source.push_str(
        r#"frame &last @flip(duration: 100ms)
    }
    choreography flow(active) { from true -> false {
        &item500 { play slide duration: 100ms curve: .linear phase: .enter }
        &last { play slide duration: 100ms curve: .linear phase: .enter }
    } }
}"#,
    );
    reject(&source, "E212", "@flip conflicts with choreography");
}
