use fret_compiler::{CompileOptions, CompileOutput, MemoryPackageFs, Severity, compile_package};
use fret_loader::{BundleRole, RomRecordTag, SafeBytes, SectionKind};

use crate::support::Bundle;

fn package(role: &str, source: &str) -> CompileOutput {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        format!(
            "[package]\nname = 'ui'\nversion = '1.0.0'\nrole = '{role}'\nentry = 'src/ui.fret'\n"
        ),
    );
    fs.insert_text("ui/src/ui.fret", format!("@fret(1)\n{source}"));
    compile_package(&fs, "ui", None, &CompileOptions::default())
}

#[track_caller]
fn clean(output: &CompileOutput) {
    assert!(output.diagnostics.is_empty(), "{:#?}", output.diagnostics);
}

#[track_caller]
fn rejects(output: &CompileOutput, code: &str, message: &str) {
    assert!(output.fretb.is_none());
    assert!(
        output.diagnostics.iter().any(|d| {
            d.severity == Severity::Error
                && d.code == code
                && d.message.contains(message)
                && d.span.is_some_and(|(start, end)| start < end)
        }),
        "expected {code} ({message}): {:#?}",
        output.diagnostics
    );
}

#[test]
fn theme_masks_classify_overrides_in_the_emitted_token_table() {
    for (ty, base, override_, mask) in [
        ("Color", "#fff", "#000", 1),
        ("Length", "12dp", "16dp", 6),
        ("RatioScale", "1.0x", "1.4x", 6),
        ("Number", "1.0", "1.4", 7),
        ("Ratio", "25%", "75%", 7),
        ("String", "\"a\"", "\"b\"", 7),
        ("TextStyle", "{ font_size: 12dp }", "{ font_size: 18dp }", 7),
        ("RatioScale", "1.0x", "1.0x", 6),
    ] {
        let output = package(
            "app",
            &format!(
                "tokens Palette {{ value: {ty} = {base} }}\n\
                 theme changed for Palette {{ value = {override_} }}\n\
                 export component App() {{ row @theme(apply: changed) }}\n"
            ),
        );
        clean(&output);
        let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
        let raw = SafeBytes::new(bundle.require_section(SectionKind::RawTokenTables));
        assert_eq!(raw.u32_le(0), Some(1)); // One schema.
        assert_eq!(raw.u32_le(4), Some(1)); // One theme.
        assert_eq!(raw.u32_le(20), Some(1)); // One field in the schema.
        let theme = 16 + 8 + 4 + if ty == "TextStyle" { 64 } else { 16 };
        assert_eq!(
            raw.u8_at(theme + 6),
            Some(mask),
            "{ty} {base} -> {override_}"
        );
        assert_eq!(raw.u32_le(theme + 8), Some(1));
    }
}

#[test]
fn explicit_theme_override_can_restore_the_base_value() {
    let output = package(
        "app",
        r#"
tokens Palette {
    measure: Length = 12dp
    inset: Length = $Palette.measure
    outer: Length = $Palette.inset + 2dp
    stable: Length = 8dp
}
theme larger for Palette { measure = 16dp }
theme reset for Palette { measure = 12dp }
export component App() { row @theme(apply: [larger, reset]) }
"#,
    );
    clean(&output);
    let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    let raw = SafeBytes::new(bundle.require_section(SectionKind::RawTokenTables));
    let schema_value = 16 + 8;
    let larger = schema_value + 4 * 20;
    let reset = larger + 12 + 3 * 20;
    assert_eq!(raw.u32_le(4), Some(2));
    assert_eq!(raw.u32_le(larger + 8), Some(3));
    assert_eq!(raw.u32_le(reset + 8), Some(3));
    assert_eq!(raw.u8_at(reset + 6), Some(6));
    for slot in 0..3 {
        let offset = slot * 20;
        let baseline = raw.slice(schema_value + offset, 20).unwrap();
        assert_eq!(raw.slice(reset + 12 + offset, 20), Some(baseline));
        assert_ne!(raw.slice(larger + 12 + offset, 20), Some(baseline));
    }
}

#[test]
fn builtin_properties_are_closed_in_actuals_when_blocks_skins_and_root_forwarding() {
    for property in [
        "shrink: 0",
        "flex_grow: 1",
        "padding_start: 8dp",
        "grid_template_columns: [1fr]",
        "align_items: .center",
        "border_raduis: 4dp",
        "width: 32dp",
        "height: 32dp",
    ] {
        let key = property.split_once(':').unwrap().0;
        for node in [
            format!("row({property})"),
            format!("row {{ when .hover {{ {property} }} }}"),
        ] {
            let output = package("app", &format!("export component App() {{ {node} }}"));
            rejects(&output, "E205", key);
        }
        for source in [
            format!("skin Invalid {{ when .hover {{ {property} }} }}"),
            format!(
                "component Surface(...root: Props<Layout, Paint>) {{ row(...root) }}\n\
                 export component App() {{ Surface({property}) }}"
            ),
            format!(
                "component Surface(...root: Props<Layout, Paint>) {{ row(...root) }}\n\
                 export component App() {{ Surface() {{ when .hover {{ {property} }} }} }}"
            ),
        ] {
            rejects(&package("app", &source), "E205", key);
        }
    }
    clean(&package(
        "app",
        r#"
tokens T { r: Length = 4dp; c: Color = #fff }
component Channel(inout selection: RowKey?) {
    row(value <=>? selection)
}
export component App() {
    state selection: RowKey? = null
    col(pad_start: 8dp, border_start_width: 1px, overflow: .clip) {
        row(align_y: .center, radius_bottom_start: $T.r, transform: { x: 2dp, scale: 1.0 })
        scroll_view(axis: .y, overscroll: .contain, ensure_visible_key: 1u64) {
            text("Wrapped", overflow_wrap: .anywhere, aria_label: "Label", max_lines: 2)
        }
        text_input(default_value: "edit", max_length: 8, ime_purpose: .normal)
        row(value: selection)
        row(value <=> selection)
        Channel(selection <=> selection)
        icon(fill: $T.c)
        meter(unit: "kg", width: "custom")
        host_slot(key: "inspector")
        render_slot(id: 7)
    }
}
"#,
    ));
    let source = r#"
component HostNode(...root: Props<Layout>) { meter(...root) }
component Relay(...root: Props<Layout>) { HostNode(...root) }
component NativeNode(...root: Props<Layout>) { slider(...root) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) } }
export component App() { col { meter(unit: "kg"); Relay(unit: "kg", width: "host"); NativeNode() } }
"#;
    clean(&package("app", source));
    for (node, property) in [
        ("render_slot(vertex_count: 7)", "vertex_count"),
        ("icon(icon_path: \"M0 0H4\")", "icon_path"),
    ] {
        let output = package("app", &format!("export component App() {{ {node} }}"));
        rejects(&output, "E205", property);
    }
    for node in [
        "slider(typo: 1)",
        "NativeNode(typo: 1)",
        "slider { when .hover { typo: 1 } }",
    ] {
        rejects(
            &package(
                "app",
                &source.replace("NativeNode() }", &format!("{node} }}")),
            ),
            "E205",
            "typo",
        );
    }
}

#[test]
fn display_modes_are_closed_and_do_not_typecheck_struct_fields_as_style() {
    for value in [
        ".flex",
        ".grid",
        ".block",
        "flag ? .grid : .auto",
        "match flag { true => .auto, false => .flex }",
    ] {
        rejects(
            &package(
                "app",
                &format!("export component App(flag: Bool) {{ row(display: {value}) }}"),
            ),
            "E205",
            "display expects .auto, .none or .contents",
        );
    }
    clean(&package(
        "app",
        r##"
tokens T { c: Color = #fff }
struct Palette { display: Color }
export component App(open: Bool, palette: Palette = { display: $T.c }) {
    let mode = open ? .auto : null
    row(display: .auto, bg: palette.display) {
        col(display: .none)
        stack(display: open ? .contents : .none) { row }
        col(display: mode ?? .none)
    }
}
"##,
    ));
    let source = r#"
enum Mode { Wrapped(u64), Default }
export component App(pick: Bool) {
    let mode: Mode = pick ? .Wrapped(.auto) : .Default
    row(display: match mode { .Wrapped(value) => value, .Default => .none })
}
"#;
    clean(&package("app", source));
    rejects(
        &package("app", &source.replace(".Wrapped(.auto)", ".Wrapped(.grid)")),
        "E205",
        "display expects .auto, .none or .contents",
    );
}

#[test]
fn auto_repeat_bounds_follow_the_container_track_algebra() {
    for keyword in [".auto_fill", ".auto_fit"] {
        for tag in ["grid", "grid_lanes"] {
            let app = |track: &str| {
                package(
                    "app",
                    &format!(
                        "export component App() {{ {tag}(cols: [repeat({keyword}, {track}), 80px]) }}"
                    ),
                )
            };
            for track in [
                "1fr",
                "fr(2)",
                "minmax(.fit, 1fr)",
                "minmax(0px, 1fr)",
                "0px",
            ] {
                rejects(&app(track), "E205", "positive fixed bound");
            }
            for track in ["10px", "minmax(2px, 1fr)", "minmax(.fit, 20%)"] {
                clean(&app(track));
            }
            for track in [".fit", "fit_content(50px)", "minmax(.fit, .fit)"] {
                if tag == "grid_lanes" {
                    clean(&app(track));
                } else {
                    rejects(&app(track), "E205", "positive fixed bound");
                }
            }
        }
    }
    rejects(
        &package(
            "app",
            "export component App() { grid(rows: repeat(.auto_fit, .fit)) }",
        ),
        "E205",
        "positive fixed bound",
    );
}

#[test]
fn grid_tracks_admit_only_the_closed_track_algebra() {
    let grid = |axis: &str, value: &str| {
        package(
            "app",
            &format!(
                "export component App(w: Length, flag: Bool, progress: Ratio, size: Size = .fit) {{ grid({axis}: {value}) }}"
            ),
        )
    };
    for axis in ["cols", "rows"] {
        clean(&grid(
            axis,
            "[0, .fit, 20%, w + 8dp, 1fr, fit_content(18dp), minmax(.fit, fr(2)), repeat(2, minmax(12dp, .fit))]",
        ));
        clean(&grid(
            axis,
            "[flag ? w : .fit, match flag { true => .fit, false => w + 8dp }, fit_content((progress > 50%) ? 100dp : 200dp)]",
        ));
        for track in [
            "false",
            "size",
            ".auto",
            ".fill",
            ".unbounded",
            ".split_lead",
            ".fit(1)",
            "flex_fit(2)",
            "minmax(1fr, 2fr)",
            "minmax(fr(1), 2fr)",
            "minmax(fit_content(10dp), 20dp)",
            "minmax(2dp, repeat(2, 1fr))",
            "minmax(1dp)",
            "fit_content()",
            "fit_content(20%, 10dp)",
            "fit_content(20% + 2dp)",
            "fit_content(1fr)",
            "repeat(2)",
            "repeat(2, 1fr, 2fr)",
            "repeat(2.0, 1fr)",
            "repeat(2, [1fr])",
        ] {
            rejects(&grid(axis, &format!("[{track}]")), "E205", "");
        }
        for tracks in [
            "[]",
            "[repeat(0, 1fr)]",
            "[repeat(64, .fit), 1fr]",
            "[flag ? repeat(64, 1fr) : 1fr, 1fr]",
            "[match flag { true => 1fr, false => repeat(64, 1fr) }, 1fr]",
        ] {
            rejects(&grid(axis, tracks), "E309", "64");
        }
    }
    rejects(
        &package(
            "app",
            "export component App() { let p: Length = 20%; grid(cols: [fit_content(p)]) }",
        ),
        "E205",
        "non-percent Length",
    );
    let source = r#"
enum Measure { Fixed(length: Length, marker: Bool), Other }
enum Count { Tracks(Int) }
export component App(pick: Bool) {
    let units: Measure = pick ? .Fixed(length: 20dp, marker: true) : .Other
    let steps: Count = .Tracks(2)
    let n = match steps { .Tracks(count) => count }
    let height = match units { .Fixed(length: length, ...) => length, .Other => 12dp }
    grid(cols: [repeat(n, fit_content(height))])
}
"#;
    clean(&package("app", source));
    rejects(
        &package("app", &source.replace("20dp", "20%")),
        "E205",
        "non-percent Length",
    );
    rejects(
        &package("app", &source.replace(".Tracks(2)", ".Tracks(65)")),
        "E309",
        "64",
    );
    for prop in ["grid_col", "grid_row", "col_span", "row_span"] {
        let placement = |expr| {
            package(
                "app",
                &format!("export component App() {{ let n = 64; grid {{ row({prop}: {expr}) }} }}"),
            )
        };
        for valid in ["1", "64"] {
            clean(&placement(valid));
        }
        for invalid in ["0", "-1", "64 + 1", "n + 1"] {
            rejects(&placement(invalid), "E309", prop);
        }
    }
}

#[test]
fn grid_constant_analysis_reuses_each_immutable_initializer() {
    use std::fmt::Write;

    let mut source = String::from("export component App() { let n0 = 2\n");
    for i in 1..=48 {
        let prev = i - 1;
        writeln!(source, "let n{i} = n{prev} + n{prev} - n{prev}").unwrap();
    }
    source.push_str("grid(cols: [repeat(n48, 1fr)]) { row(grid_col: n48 + 62) } }");
    clean(&package("app", &source));
    rejects(
        &package("app", &source.replace("+ 62", "+ 63")),
        "E309",
        "grid_col",
    );
}

#[test]
fn native_properties_use_the_descriptor_value_domains() {
    let source = r#"
component NumberRoot(...root: Props<Layout>) { row(...root) { row @wire(headless::DragNumber::Input) } }
component Editor() wraps headless::DragNumber { NumberRoot(precision: 3, drag_speed: 2.0, wheel_adjust: true, unit: "kg") }
export component App() { col { Editor(); slider(collision: .swap, orientation: .vertical, large_step: 2) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) } } }
"#;
    clean(&package("app", source));
    for (valid, invalid) in [
        ("precision: 3", "precision: \"bad\""),
        ("precision: 3", "precision: 3.0"),
        ("drag_speed: 2.0", "drag_speed: \"fast\""),
        ("wheel_adjust: true", "wheel_adjust: 1"),
        ("unit: \"kg\"", "unit: false"),
        ("collision: .swap", "collision: .bounce"),
        ("orientation: .vertical", "orientation: \"diagonal\""),
    ] {
        rejects(&package("app", &source.replace(valid, invalid)), "E205", "");
    }
    rejects(
        &package(
            "app",
            "export component App() { drag_number(precision: \"bad\") }",
        ),
        "E205",
        "precision",
    );
    rejects(
        &package(
            "app",
            "export component App() { slider { when .hover { collision: .bounce } } }",
        ),
        "E205",
        "collision",
    );
}

#[test]
fn forwarding_icon_fill_requires_paint_capability() {
    let source = r##"
tokens T { c: Color = #fff }
component Glyph(...root: Props<Layout>) { icon(...root) }
export component App() { Glyph(fill: $T.c) }
"##;
    rejects(&package("app", source), "E412", "capabilities");
    for caps in ["Paint", "Layout, Paint"] {
        clean(&package("app", &source.replace("Layout", caps)));
    }
}

#[test]
fn rating_has_a_numeric_port_and_boolean_options() {
    let source = r#"
export component App(inout score: Number) wraps headless::Rating {
    event changed(Number)
    row(value <=> score, count: 5, allow_half: true, allow_clear: false) {
        on change(next) => emit self::changed(next)
        frame @wire(headless::Rating::Item) as part item
    }
}
"#;
    clean(&package("app", source));
    for (actual, invalid) in [
        ("count: 5", "count: 5dp"),
        ("allow_half: true", "allow_half: 1"),
        ("allow_clear: false", "allow_clear: 0"),
    ] {
        rejects(
            &package("app", &source.replace(actual, invalid)),
            "E205",
            "",
        );
    }
}

#[test]
fn numeric_controller_bounds_use_the_controller_context() {
    for (controller, roles) in [
        (
            "Slider",
            "row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb)",
        ),
        ("DragNumber", "row @wire(headless::DragNumber::Input)"),
    ] {
        let source = format!(
            "export component App(lo: Number, hi: Number?, by: Int) wraps headless::{controller} {{\n\
                row(min: lo, max: hi, step: by) {{ when .disabled {{ min: null; max: 5 }}; {roles} }}\n\
            }}"
        );
        clean(&package("app", &source));
        rejects(
            &package("app", &source.replace("min: lo", "min: 8dp")),
            "E205",
            "",
        );
    }
    clean(&package(
        "app",
        "export component App() { slider(min: 0, max: 100.0, step: 0.5) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) } }",
    ));
    for (controller, roles) in [
        (
            "ScrollBar",
            "row @wire(headless::ScrollBar::Track); row @wire(headless::ScrollBar::Thumb)",
        ),
        ("ScrollArea", "row @wire(headless::ScrollArea::Viewport)"),
        (
            "SplitPane",
            "row @wire(headless::SplitPane::First); row @wire(headless::SplitPane::Handle); row @wire(headless::SplitPane::Second)",
        ),
    ] {
        let source = format!(
            "export component App(by: Number?) wraps headless::{controller} {{ row(step: by) {{ {roles} }} }}"
        );
        clean(&package("app", &source));
        rejects(
            &package("app", &source.replace("step: by", "step: 1dp")),
            "E205",
            "",
        );
    }
    clean(&package(
        "app",
        "export component App() wraps headless::Meter { row(min: 0, max: 1.0) }",
    ));
    for (controller, prop) in [
        ("Meter", "step"),
        ("ScrollBar", "min"),
        ("ScrollBar", "max"),
    ] {
        rejects(
            &package(
                "app",
                &format!(
                    "export component App() wraps headless::{controller} {{ row({prop}: 1) }}"
                ),
            ),
            "E205",
            prop,
        );
    }
    let toast = "export component App() wraps headless::ToastViewport { row(default_expanded: false) { row @wire(headless::ToastViewport::Item) } }";
    clean(&package("app", toast));
    rejects(
        &package("app", &toast.replace(": false", ": 1")),
        "E205",
        "",
    );
    clean(&package(
        "app",
        r#"
component SliderRoot(lo: Number) { row(min: lo) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb); row(w: clamp(8dp, .fit, 32dp)) } }
export component App(lo: Number) wraps headless::Slider { SliderRoot(lo: lo) }
"#,
    ));
    clean(&package(
        "app",
        "export component App() { row(w: clamp(8dp, .fit, 32dp)) }",
    ));
    rejects(
        &package("app", "export component App() { row(min: 8) }"),
        "E205",
        "",
    );
}

#[test]
fn a_delegated_root_is_checked_in_each_instance_context() {
    let source = r#"
component Surface(...root: Props<Layout>) { row(...root) { slot } }
component Relay(...root: Props<Layout>) { Surface(...root) { slot } }
component Volume(lo: Number, hi: Number?) wraps headless::Slider {
    Relay(min: lo, max: hi, step: 0.5) { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
}
component Scroll(by: Number) wraps headless::ScrollArea { Relay(step: by) { row @wire(headless::ScrollArea::Viewport) } }
export component App() { col { Surface(w: clamp(8dp, .fit, 32dp)); Volume(lo: 0, hi: 1); Scroll(by: 1) } }
"#;
    clean(&package("app", source));
    for (from, to) in [
        ("min: lo", "min: 8dp"),
        ("w: clamp(8dp, .fit, 32dp)", "min: 8"),
        ("step: by", "step: 8dp"),
    ] {
        rejects(&package("app", &source.replace(from, to)), "E205", "");
    }
}

#[test]
fn native_events_bind_named_and_positional_payloads_with_controller_types() {
    let source = r#"
component DockTabBar(active: RowKey?) wraps headless::Tabs {
    event closed(RowKey)
    event changed(RowKey?)
    row(value: active) {
        on close(tab) => emit self::closed(tab)
        on change(next) => emit self::changed(next)
        row @wire(headless::Tabs::Tab)
    }
}
component Outline() wraps headless::TreeView {
    event renamed(key: RowKey, label: String)
    event selected(List<RowKey>)
    event activated(RowKey)
    col(selection_mode: .multiple, default_value: [1u64]) {
        on rename(label: new_name, key: item) => emit self::renamed(item, new_name)
        on select(rows) => emit self::selected(rows)
        on activate(row_key) => emit self::activated(row_key)
        row @wire(headless::TreeView::Content)
    }
}
component Transfer() wraps headless::SlotTransfer {
    event picked(RowKey)
    event moved(from: RowKey, to: RowKey)
    row {
        on pickup(source) => emit self::picked(source)
        on transfer(source, destination) => emit self::moved(source, destination)
        on cancel(source) => emit self::picked(source)
        row(item_key: 1u64) @wire(headless::SlotTransfer::Slot) as part slot
    }
}
export component App() {
    event changed(String)
    event changed_slider(Number)
    event changed_range(List<Number>)
    event changed_number(Number?)
    col {
        DockTabBar(active: null)
        Outline()
        Transfer()
        text_input(value: "old") { on change(next) => emit self::changed(next) }
        slider(value: 0) {
            on change(next) => {
                let inferred = [next]
                emit self::changed_range(inferred)
                emit self::changed_slider(next * 0.5)
            }
            row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb)
        }
        slider(value: [0, 1]) { on change(next) => emit self::changed_range(next); row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
        drag_number(value: 1.0, allow_empty: true) { on change(next) => emit self::changed_number(next); row @wire(headless::DragNumber::Input) }
    }
}
"#;
    let output = package("app", source);
    clean(&output);
    let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    let binders = rom_event_fields(&bundle);
    for (owner, name, ordinal) in [
        ("DockTabBar", "key", 0),
        ("Outline", "label", 1),
        ("Outline", "key", 0),
        ("Transfer", "from", 0),
        ("Transfer", "to", 1),
    ] {
        assert!(
            binders.contains(&(owner, Some(name), ordinal)),
            "{binders:?}"
        );
    }
    for (from, to) in [
        ("close(tab)", "close(unknown: tab)"),
        ("event closed(RowKey)", "event closed(String)"),
        (
            "transfer(source, destination)",
            "transfer(source, destination, extra)",
        ),
    ] {
        rejects(&package("app", &source.replace(from, to)), "E205", "");
    }
    clean(&package(
        "app",
        r#"
component Child() wraps headless::Tabs {
    event close(reason: String)
    row { row @wire(headless::Tabs::Tab) }
}
export component App() {
    event dismissed(String)
    Child() { on close(reason) => emit self::dismissed(reason) }
}
"#,
    ));
    rejects(
        &package(
            "app",
            "export component App() wraps headless::Popover { row { on dismiss(extra) => emit self::unused() } }",
        ),
        "E205",
        "payload field",
    );
}

#[test]
fn controller_events_use_native_modes_and_payload_shapes() {
    let source = r#"
export component App(can_clear: Bool, current: Number?) {
    event resized(List<Number?>)
    event integral(Int)
    event moved(sources: List<Int>, target: Int, zone: String)
    event received(external: Bool, kind: u64, handles: List<u64>, text: String?, target: String, zone: String)
    event closed(String)
    event expanded(Bool)
    event submitted()
    col {
        let whole = true
        drag_number(allow_empty: can_clear) {
            on change(amount) => {
                let inferred = [amount]
                emit self::resized(inferred)
            }
            row @wire(headless::DragNumber::Input)
        }
        drag_number(value: current) {
            on change(amount) => {
                let inferred = [amount]
                emit self::resized(inferred)
            }
            row @wire(headless::DragNumber::Input)
        }
        drag_number(default_value: null) {
            on change(amount) => {
                let inferred = [amount]
                emit self::resized(inferred)
            }
            row @wire(headless::DragNumber::Input)
        }
        drag_number(integer: whole) { on change(amount) => emit self::integral(amount); row @wire(headless::DragNumber::Input) }
        tree_view(value: -1, selection_mode: .single) {
            on drop(sources, target, zone) => emit self::moved(sources: sources, target: target, zone: zone)
            row @wire(headless::TreeView::Content)
        }
        tree_view(value: "target", selection_mode: .single) {
            on drop(external: from_host, kind: tag, handles: ids, text: message, target: row_id, zone: drop_zone) =>
                emit self::received(external: from_host, kind: tag, handles: ids, text: message, target: row_id, zone: drop_zone)
            row @wire(headless::TreeView::Content)
        }
        tree_view(default_value: "target") {
            on drop(target: row_id, ...) => emit self::closed(row_id)
            row @wire(headless::TreeView::Content)
        }
        tabs(value: "main") { on close(key) => emit self::closed(key); row @wire(headless::Tabs::Tab) }
        toast_viewport { on expanded_change(open) => emit self::expanded(open); row @wire(headless::ToastViewport::Item) }
        form { on submit => emit self::submitted() }
    }
}
"#;
    let output = package("app", source);
    clean(&output);
    let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    let fields = rom_event_fields(&bundle);
    for name in [
        "sources", "target", "zone", "external", "kind", "handles", "text", "expanded",
    ] {
        assert!(
            fields.iter().any(|(_, field, _)| *field == Some(name)),
            "{fields:?}"
        );
    }
    rejects(
        &package(
            "app",
            &source.replace("on submit =>", "on submit(extra) =>"),
        ),
        "E205",
        "payload field",
    );
    for (control, actuals, style) in [
        ("drag_number", "integer: mode", ""),
        ("listbox", "multiple: mode", ""),
        (
            "tree_view",
            "selection_mode: mode ? .single : .multiple",
            "",
        ),
        ("listbox", "multiple: false", "when mode { multiple: true }"),
    ] {
        let roles = match control {
            "drag_number" => "row @wire(headless::DragNumber::Input)",
            "tree_view" => "row @wire(headless::TreeView::Content)",
            _ => "",
        };
        let dynamic = format!(
            "export component App(mode: Bool) {{ event changed(); {control}({actuals}) {{ {style} on change(next) => emit self::changed(); {roles} }} }}"
        );
        rejects(&package("app", &dynamic), "E205", "dynamic");
        clean(&package("app", &dynamic.replace("change(next)", "change")));
    }
}

#[test]
fn a_clearing_toggle_group_binds_a_nullable_key() {
    for mode in [
        "",
        ", allow_empty: true",
        ", allow_empty: can_clear",
        ", multiple: can_clear",
        ", multiple: can_clear, allow_empty: can_clear",
    ] {
        let source = format!(
            r#"
export component App(can_clear: Bool) {{
    event changed(List<String?>)
    toggle_group(value: "current"{mode}) {{
        on change(key) => {{
            let inferred = [key]
            emit self::changed(inferred)
        }}
        row @wire(headless::ToggleGroup::Item)
    }}
}}
"#
        );
        clean(&package("app", &source));
    }
    clean(&package(
        "app",
        r#"
export component App() {
    event changed(String)
    toggle_group(value: "current", allow_empty: false) {
        on change(key) => emit self::changed(key)
        row @wire(headless::ToggleGroup::Item)
    }
}
"#,
    ));
}

#[test]
fn slider_change_uses_forwarded_values_or_resolved_thumb_wires() {
    let source = r#"
component Range(...root: Props<Layout>) wraps headless::Slider {
    event changed(List<Number>)
    row(...root) { on change(next) => emit self::changed(next); row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }
}
component Relay(...root: Props<Layout>) { Range(...root) }
component Grip() { row as export part grip: Skin<Paint> }
export component App() {
    event changed(List<Number>)
    col {
        Relay(default_value: [0, 1])
        slider {
            on change(next) => emit self::changed(next)
            row @wire(headless::Slider::Track) as part track
            Grip() @wire(headless::Slider::Thumb) as part thumb = grip
            row @wire(headless::Slider::Thumb) as part thumb
        }
    }
}
"#;
    clean(&package("app", source));
    rejects(&package("app", &source.replace("[0, 1]", "0")), "E205", "");
    rejects(
        &package(
            "app",
            &source.replace("row @wire(headless::Slider::Thumb) as part thumb", "row"),
        ),
        "E205",
        "",
    );
    let dynamic = source.replace("App()", "App(more: Bool)").replace(
        "row @wire(headless::Slider::Thumb) as part thumb",
        "if more { row @wire(headless::Slider::Thumb) as part thumb }",
    );
    rejects(&package("app", &dynamic), "E205", "Slider value shape");
    clean(&package(
        "app",
        &dynamic.replace(
            "on change(next) => emit self::changed(next)\n            row @wire(headless::Slider::Track) as part track",
            "on change => { let ignored = 0 }\n            row @wire(headless::Slider::Track) as part track",
        ),
    ));
}

#[test]
fn native_payloads_follow_wires_across_components_and_stop_at_nested_controllers() {
    let slider = r#"
export component Grip() wraps headless::Slider::Thumb { row }
export component App() {
    event changed(List<Number>)
    slider {
        on change(next) => emit self::changed(next)
        row @wire(headless::Slider::Track) {
            Grip()
            row @wire(headless::Slider::Thumb) as part handle
        }
    }
}"#;
    clean(&package("app", slider));
    rejects(
        &package(
            "app",
            &slider.replace("Grip()\n", "row as part thumb; slider { row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) as part thumb }\n"),
        ),
        "E205",
        "",
    );
    let choices = r#"
export component App() {
    event picked(List<String>)
    listbox(multiple: true) {
        on select(keys) => emit self::picked(keys)
        row(item_key: "one") @wire(headless::Listbox::Option) as part caption
    }
}"#;
    clean(&package("app", choices));
    clean(&package("app", &choices.replace(" as part caption", "")));
    rejects(
        &package(
            "app",
            &choices.replace(
                "@wire(headless::Listbox::Option) as part caption",
                "as part option; listbox { row(item_key: 42) @wire(headless::Listbox::Option) as part option }",
            ),
        ),
        "E205",
        "RowKey type",
    );
}

#[test]
fn native_selection_uses_wire_keys_and_forwarded_modes() {
    let source = r#"
component OptionRoot(id: String, ...root: Props<Paint>) { row(item_key: id, ...root) }
component OptionSurface(id: String, ...root: Props<Paint>) { OptionRoot(id: id, ...root) }
component OptionRow(id: String) { OptionSurface(id: id) as export part choice: Skin<Paint> }
component Choices(...root: Props<Layout>) wraps headless::Listbox {
    event picked(List<String>)
    col(multiple: false, ...root) {
        on select(keys) => emit self::picked(keys)
        OptionRow(id: "one") @wire(headless::Listbox::Option) as part option = choice
        row(item_key: "two") @wire(headless::Listbox::Option) as part option
    }
}
export component App(multiple: Bool) { Choices(multiple: true) }
"#;
    clean(&package("app", source));
    for (from, to, detail) in [
        (
            "Choices(multiple: true)",
            "Choices(multiple: multiple)",
            "dynamic `multiple`",
        ),
        ("item_key: \"two\"", "item_key: 2", "RowKey type"),
        ("item_key: \"two\"", "item_key: 2u64", "RowKey type"),
        (
            "col(multiple: false, ...root)",
            "col(...root, multiple: false)",
            "expression type",
        ),
    ] {
        rejects(&package("app", &source.replace(from, to)), "E205", detail);
    }
    rejects(
        &package(
            "app",
            "export component App() { event picked(RowKey?); listbox { on select(key) => emit self::picked(key) } }",
        ),
        "E205",
        "RowKey type",
    );
}

#[test]
fn native_selection_checks_the_fallback_of_an_optional_part_key() {
    let source = r#"
export component App(key_id: Int?) {
    event changed(List<Int>)
    listbox(multiple: true) {
        on select(keys) => emit self::changed(keys)
        row(item_key: key_id) @wire(headless::Listbox::Option) as part option
    }
}
"#;
    clean(&package("app", source));
    rejects(
        &package(
            "app",
            &source.replace("item_key: key_id", "item_key: key_id, key: \"fallback\""),
        ),
        "E205",
        "RowKey type",
    );
}

#[test]
fn drag_number_uses_effective_integer_and_nullable_modes() {
    let source = r#"
component Editor(...root: Props<Layout>) wraps headless::DragNumber {
    event edited(Int?)
    row(integer: false, ...root) { on change(amount) => emit self::edited(amount); row @wire(headless::DragNumber::Input) }
}
export component App(integer: Bool, clear: Bool) { Editor(integer: true, allow_empty: clear) }
"#;
    clean(&package("app", source));
    rejects(
        &package("app", &source.replace("integer: true", "integer: integer")),
        "E205",
        "dynamic `integer`",
    );
    rejects(
        &package("app", &source.replace("edited(Int?)", "edited(Int)")),
        "E205",
        "expression type",
    );
    clean(&package(
        "app",
        &source
            .replace("edited(Int?)", "edited(Int)")
            .replace("allow_empty: clear", "allow_empty: false"),
    ));
}

fn rom_event_fields<'a>(bundle: &Bundle<'a>) -> Vec<(&'a str, Option<&'a str>, u32)> {
    let strings = SafeBytes::new(bundle.require_section(SectionKind::StringAndSymPool));
    let strings_start = 32 + strings.u32_le(0).unwrap() as usize * 8;
    let string = |id: u32| {
        let entry = 32 + id as usize * 8;
        let start = strings_start + strings.u32_le(entry).unwrap() as usize;
        let length = strings.u32_le(entry + 4).unwrap() as usize;
        std::str::from_utf8(strings.slice(start, length).unwrap()).unwrap()
    };
    let rom = SafeBytes::new(bundle.require_section(SectionKind::TemplateRom));
    let mut offset = 16;
    let mut fields = Vec::new();
    for _ in 0..rom.u32_le(0).unwrap() {
        let owner = string(rom.u32_le(offset + 4).unwrap());
        let values = rom.u32_le(offset + 8).unwrap() as usize;
        let records = rom.u32_le(offset + 12).unwrap();
        offset += 16;
        for _ in 0..records {
            let refs = usize::from(rom.u16_le(offset + 2).unwrap());
            let words = usize::from(rom.u16_le(offset + 18).unwrap());
            if rom.u16_le(offset) == Some(RomRecordTag::BindField as u16) && words != 0 {
                assert_eq!(words, 2);
                let symbol = rom.u32_le(offset + 8).unwrap();
                let name = (symbol != u32::MAX).then(|| string(symbol));
                let ordinal = rom.u32_le(offset + 20 + refs * 4).unwrap();
                fields.push((owner, name, ordinal));
            }
            offset += 20 + (refs + words) * 4;
        }
        offset += values * 20;
    }
    fields
}

#[test]
fn a_mod_reports_only_its_own_unused_asset_globs() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[workspace]\nmembers = ['host', 'art', 'mod']\n",
    );
    fs.insert_text(
        "host/fret.toml",
        "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/host.fret'\n\
         [dependencies]\nart = { path = '../art' }\n\
         [assets]\ninclude = ['assets/host.svg']\n[lints]\nunused_asset_glob = 'deny'\n",
    );
    fs.insert_text(
        "host/src/host.fret",
        "@fret(1)\nimport { Mark } from \"art\"\nconst own: AssetRef<Icon> = \"assets/host.svg\"\n\
         export component Host() { row as export part surface: Skin<Paint> { Mark(); icon(own) } }\n",
    );
    fs.insert_text(
        "art/fret.toml",
        "[package]\nname = 'art'\nversion = '1.0.0'\nrole = 'library'\n\
         [exports]\n'.' = 'src/art.fret'\n\
         [assets]\ninclude = ['assets/icon.svg']\n[lints]\nunused_asset_glob = 'deny'\n",
    );
    fs.insert_text(
        "art/src/art.fret",
        "@fret(1)\nconst glyph: AssetRef<Icon> = \"assets/icon.svg\"\nexport component Mark() { icon(glyph) }\n",
    );
    fs.insert_text(
        "mod/fret.toml",
        "[package]\nname = 'mod'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/mod.fret'\n\
         [mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n\
         [assets]\ninclude = ['assets/unused.svg', 'assets/used.svg']\n[lints]\nunused_asset_glob = 'warn'\n",
    );
    fs.insert_text(
        "mod/src/mod.fret",
        "@fret(1)\nconst glyph: AssetRef<Icon> = \"assets/used.svg\"\n@mod override Host { part surface { bg: #fff } }\n",
    );
    for asset in [
        "host/assets/host.svg",
        "art/assets/icon.svg",
        "mod/assets/used.svg",
        "mod/assets/unused.svg",
    ] {
        fs.insert_text(asset, "<svg width=\"8\" height=\"8\"/>");
    }
    let opts = CompileOptions::default();
    let host = compile_package(&fs, "host", None, &opts);
    clean(&host);
    assert!(host.fretb.is_some());
    let output = compile_package(&fs, "mod", None, &opts);
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let [diagnostic] = output.diagnostics.as_slice() else {
        panic!("expected one Mod lint: {:#?}", output.diagnostics);
    };
    assert_eq!(diagnostic.code, "unused_asset_glob");
    assert_eq!(diagnostic.path, "mod/fret.toml");
    assert_eq!(diagnostic.severity, Severity::Warning);
    assert!(diagnostic.message.contains("assets/unused.svg"));
}

#[test]
fn a_mod_reports_unused_asset_globs_from_imported_libraries() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[workspace]\nmembers = ['host', 'mod', 'art']\n",
    );
    fs.insert_text(
        "host/fret.toml",
        "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n",
    );
    fs.insert_text(
        "host/src/main.fret",
        "@fret(1)\nexport component Host() { row as export part surface: Skin<Paint> }\n",
    );
    fs.insert_text("mod/fret.toml", "[package]\nname = 'mod'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n[dependencies]\nart = { path = '../art' }\n");
    fs.insert_text(
        "mod/src/main.fret",
        "@fret(1)\nimport { ink } from \"art\"\n@mod override Host { part surface { bg: ink } }\n",
    );
    fs.insert_text("art/fret.toml", "[package]\nname = 'art'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/art.fret'\n'./extra' = 'src/extra.fret'\n[assets]\ninclude = ['assets/icon.svg']\n[lints]\nunused_asset_glob = 'deny'\n");
    fs.insert_text(
        "art/src/art.fret",
        "@fret(1)\nexport const ink: Color = #fff\n",
    );
    fs.insert_text(
        "art/src/extra.fret",
        "@fret(1)\nexport const accent: Color = #000\n",
    );
    fs.insert_text("art/assets/icon.svg", "<svg width=\"8\" height=\"8\"/>");
    let output = compile_package(&fs, "mod", None, &CompileOptions::default());
    let [diagnostic] = output.diagnostics.as_slice() else {
        panic!("expected one dependency lint: {:#?}", output.diagnostics);
    };
    assert_eq!(diagnostic.code, "unused_asset_glob");
    assert_eq!(diagnostic.path, "art/fret.toml");
    assert_eq!(diagnostic.severity, Severity::Error);
    assert!(output.fretb.is_none());
}

#[test]
fn a_mod_does_not_lint_asset_globs_for_a_partial_shared_library() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[workspace]\nmembers = ['host', 'mod', 'art']\n",
    );
    fs.insert_text("host/fret.toml", "[package]\nname = 'host'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/main.fret'\n[dependencies]\nart = { path = '../art' }\n");
    fs.insert_text("host/src/main.fret", "@fret(1)\nimport { host_icon } from \"art/host\"\nexport component Host() { row as export part surface: Skin<Paint> { icon(host_icon) } }\n");
    fs.insert_text("mod/fret.toml", "[package]\nname = 'mod'\nversion = '1.0.0'\nrole = 'mod'\nentry = 'src/main.fret'\n[mod]\ntarget = 'host'\ntarget_version = '>=1.0, <2.0'\n[dependencies]\nart = { path = '../art' }\n");
    fs.insert_text("mod/src/main.fret", "@fret(1)\nimport { ink } from \"art/mod\"\n@mod override Host { part surface { bg: ink } }\n");
    fs.insert_text("art/fret.toml", "[package]\nname = 'art'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'./host' = 'src/host.fret'\n'./mod' = 'src/mod.fret'\n[assets]\ninclude = ['assets/host.svg']\n[lints]\nunused_asset_glob = 'deny'\n");
    fs.insert_text(
        "art/src/host.fret",
        "@fret(1)\nexport const host_icon: AssetRef<Icon> = \"assets/host.svg\"\n",
    );
    fs.insert_text(
        "art/src/mod.fret",
        "@fret(1)\nexport const ink: Color = #fff\n",
    );
    fs.insert_text("art/assets/host.svg", "<svg width=\"8\" height=\"8\"/>");
    clean(&compile_package(
        &fs,
        "host",
        None,
        &CompileOptions::default(),
    ));
    let output = compile_package(&fs, "mod", None, &CompileOptions::default());
    clean(&output);
    assert!(output.fretb.is_some());
}

#[test]
fn library_pure_functions_have_the_same_inline_budget_as_app_dags() {
    let function = |parts: usize| {
        format!(
            "export fn message(value: String) -> String = f\"{}\"\n",
            "{value}".repeat(parts)
        )
    };
    let at_limit = function(128);
    clean(&package("library", &at_limit));
    let app = |function: &str| {
        format!("{function}export component App(value: String) {{ text(message(value)) }}")
    };
    assert!(package("app", &app(&at_limit)).fretb.is_some());
    rejects(&package("library", &function(129)), "E611", "256");
    rejects(
        &package(
            "library",
            &format!(
                "{at_limit}export component Caption(value: String) {{ text(f\"{{message(value)}}\") }}"
            ),
        ),
        "E611",
        "256",
    );
}

#[test]
fn app_computed_splits_dynamic_let_chains_at_the_branch_limit() {
    for depth in [16, 17, 24, 33] {
        let mut body = String::from("let v0 = seed\n");
        for i in 1..depth {
            body.push_str(&format!("let v{i} = flag ? v{} : {i}\n", i - 1));
        }
        let source = format!(
            "export component App(flag: Bool, seed: Int) {{ computed result: Int {{\n{body}flag ? v{} : 0\n}}\ntext(f\"{{result}}\") }}",
            depth - 1
        );
        let output = package("app", &source);
        assert!(output.fretb.is_some(), "{depth}: {:?}", output.diagnostics);
    }
}

#[test]
fn library_pure_functions_use_the_abi_branch_depth_limit() {
    let function = |levels: usize| {
        let body = (0..levels).fold("value".to_owned(), |tail, _| format!("flag ? ({tail}) : 0"));
        format!("export fn choose(flag: Bool, value: Int) -> Int = {body}")
    };
    clean(&package("library", &function(16)));
    rejects(&package("library", &function(17)), "E611", "choose");
}

#[test]
fn library_constants_and_pure_aliases_use_abi_verification_at_their_source() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text("ui/fret.toml", "[package]\nname = 'ui'\nversion = '1.0.0'\nrole = 'library'\n[exports]\n'.' = 'src/ui.fret'\n'./values' = 'src/values.fret'\n");
    fs.insert_text(
        "ui/src/ui.fret",
        "@fret(1)\nexport const unrelated: Int = 0\n",
    );
    let path = "ui/src/values.fret";
    let prefix = "@fret(1)\n// Original UTF-8 offsets 范围\n";
    let expr =
        |levels: usize| (0..levels).fold("1".to_owned(), |tail, _| format!("true ? ({tail}) : 0"));
    for head in ["export const value: Int", "let value: Int"] {
        fs.insert_text(path, format!("{prefix}{head} = {}\n", expr(16)));
        clean(&compile_package(
            &fs,
            "ui",
            None,
            &CompileOptions::default(),
        ));
        let decl = format!("{head} = {}", expr(17));
        fs.insert_text(path, format!("{prefix}{decl}\n"));
        let output = compile_package(&fs, "ui", None, &CompileOptions::default());
        let [diagnostic] = output.diagnostics.as_slice() else {
            panic!("expected one ABI diagnostic: {:#?}", output.diagnostics);
        };
        assert_eq!(diagnostic.code, "E611");
        assert_eq!(diagnostic.severity, Severity::Error);
        assert_eq!(diagnostic.path, path);
        assert_eq!(
            diagnostic.span,
            Some((prefix.len() as u32, (prefix.len() + decl.len()) as u32))
        );
    }
}

#[test]
fn library_size_clamps_reject_nested_size_operands_early() {
    let source = "export fn bounded(value: Length) -> Size = clamp(4dp, value, 64dp)\n";
    let valid = format!(
        "{source}fn bounded_length(value: Length) -> Length = clamp(4dp, value, 64dp)\n\
             export component Caption(value: Length) {{\n\
                 text(\"x\", w: bounded(value), h: clamp(0dp, .fit, 80dp))\n\
                 row(w: clamp(0dp, bounded_length(value), 96dp))\n\
                 row(w: clamp(0dp, clamp(4dp, value, 64dp), 96dp))\n\
             }}"
    );
    clean(&package("library", &valid));
    let app = package("app", &valid);
    clean(&app);
    assert!(app.fretb.is_some());
    for invalid in [
        "export fn bad(value: Length) -> Size = clamp(0dp, bounded(value), 96dp)",
        "export fn bad(value: Length, compact: Bool) -> Size = clamp(0dp, compact ? bounded(value) : .fit, 96dp)",
        "export component Caption() { row(w: clamp(0dp, clamp(4dp, 1fr, 64dp), 96dp)) }",
        "export component Caption() { let s: Size = clamp(0dp, 1fr, 100dp); row(w: clamp(0dp, s, 96dp)) }",
        "export component Caption() { let s: Size = clamp(0dp, 1fr, 100dp); row(w: clamp(0dp, [s][0], 96dp)) }",
        "export component Caption(flag: Bool) { let s: Size = clamp(0dp, 1fr, 100dp); row(w: clamp(0dp, flag ? s : .fit, 96dp)) }",
        "export component Caption(flag: Bool) { let s: Size = clamp(0dp, 1fr, 100dp); row(w: clamp(0dp, match flag { true => .fit, false => s }, 96dp)) }",
        "enum Bounds { Bounded(Size), Fit }\nexport component Caption(flag: Bool) { let wrapped: Bounds = flag ? .Bounded(clamp(0dp, 1fr, 100dp)) : .Fit; row(w: clamp(0dp, match wrapped { .Bounded(spec) => spec, .Fit => .fit }, 96dp)) }",
    ] {
        rejects(
            &package("library", &format!("{source}{invalid}")),
            "E611",
            "nested",
        );
    }
}

#[test]
fn size_clamp_accepts_a_coalesced_optional_length() {
    let source = r#"
export component App(val: Length?, policy: Size?, flag: Bool) {
    col {
        row(w: clamp(0dp, val ?? 24dp, 96dp))
        row(w: policy ?? clamp(0dp, .fit, 96dp))
        row(w: clamp(0dp, flag ? (val ?? 24dp) : 32dp, 96dp))
    }
}
"#;
    for role in ["app", "library"] {
        clean(&package(role, source));
    }
}

#[test]
fn size_clamp_proves_atoms_across_constructors_and_component_ports() {
    for atom in ["fr(1)", "1fr"] {
        let valid = format!(
            "export component App(flag: Bool) {{ let item: Size = {atom}; row(w: clamp(0dp, flag ? item : .fit, 80dp), h: clamp(2dp, .fit, {atom})) }}"
        );
        clean(&package("app", &valid));
        for expr in [
            format!("clamp(1dp, {atom}, 48dp)"),
            format!("[clamp(1dp, {atom}, 48dp)][0]"),
        ] {
            let source = format!("export component App() {{ row(w: clamp(0dp, {expr}, 80dp)) }}");
            if expr.starts_with('[') {
                // An uncontextualized list already rejects the inner clamp as scalar.
                rejects(&package("app", &source), "E205", "clamp operand");
            } else {
                rejects(&package("app", &source), "E611", "nested");
            }
        }
    }
    for (ty, expr) in [
        ("Size", "input"),
        ("Size?", "input ?? 24dp"),
        ("Size", "[input][0]"),
        ("Size", "{ width: input }.width"),
    ] {
        let source = format!(
            "component Child(input: {ty}) {{ let alias = {expr}; row(w: clamp(0dp, alias, 80dp)) }} export component App() {{ Child(input: clamp(1dp, fr(1), 48dp)) }}"
        );
        for role in ["app", "library"] {
            let output = package(role, &source);
            rejects(&output, "E611", "nested");
            assert!(output.fretb.is_none());
        }
    }
}

#[test]
fn length_comparisons_and_quotients_require_representable_operands() {
    let source = |expr: &str| {
        format!(
            "fn identity(x: Length) -> Length = x\nfn percent() -> Length = pct(15)\nexport component App(flag: Bool) {{ let portion = pct(10); let width = 8dp; let result = {expr}; row }}"
        )
    };
    for expr in [
        "1rem > 20dp",
        "lerp(1rem, 20dp, 0.5) < 2px",
        "1px == 1dp",
        "(1dp + 1rem) >= 20px",
        "identity(1dp) / width",
        "(width + 1dp) / 4dp",
        "min(1px, 2px) / 1px",
        "(flag ? 2rem : 4dp) != width",
        "width * 2 / 1dp",
    ] {
        clean(&package("app", &source(expr)));
    }
    for expr in [
        "10% < 1dp",
        "pct(10) <= width",
        "width == portion",
        "width != percent()",
        "identity(20%) >= width",
        "width > (flag ? portion : width)",
        "(width + 10%) < 2dp",
        "1dp / 1px",
        "width / portion",
        "[width, portion][1] < width",
        "20% / 10%",
        "pct(10) / width",
        "(1dp + 1px) / width",
        "min(10dp, 20px) < 15dp",
        "clamp(1dp, 2rem, 5dp) / width",
        "(flag ? 1dp : 1px) / width",
    ] {
        let output = package("app", &source(expr));
        rejects(&output, "E205", "Length");
        assert!(output.fretb.is_none(), "{expr}");
    }
}

#[test]
fn only_portable_size_constructors_cross_host_action_boundaries() {
    for (signature, args) in [
        ("Size", "VALUE"),
        ("width: Size?", "width: VALUE"),
        ("Bounds", "{ width: VALUE }"),
        ("Resize", ".Track(VALUE)"),
        ("Resize", ".Named(bounds: { width: VALUE })"),
        ("List<Bounds?>", "[{ width: VALUE }, null]"),
        ("(Size, Length)", "(VALUE, 24px)"),
    ] {
        for (value, portable) in [
            ("24px", true),
            (".auto", true),
            ("50%", true),
            ("100%", true),
            ("min(24px, 32px)", true),
            ("max(12dp, 24dp)", true),
            ("min(ceiling, 24px)", true),
            ("24px + 2dp", true),
            ("(24px + 2rem) - 2rem", true),
            ("24px + 2rem", false),
            ("min(24px + 2rem, 48px + 1rem)", false),
            (".fit", false),
            (".fill", false),
            ("1fr", false),
            ("fr(1)", false),
            ("min(fr(1), fr(2))", false),
            ("max(fr(1), min(fr(2), fr(3)))", false),
            ("flex_fit(1)", false),
            ("clamp(12px, 24px, 60px)", false),
            ("at_least(12px,24px)", false),
            ("at_most(60px)", false),
            ("at_most(24px,60px)", false),
            (".split_lead", false),
            (".unbounded", false),
        ] {
            let args = args.replace("VALUE", value);
            for boundary in [
                format!(
                    "export component App() {{ button(a11y_label: \"Dispatch\") {{ on click => emit dispatch({args}) }} }}"
                ),
                format!(
                    "keymap {{ @shortcut(\"F2\", dispatch({args})) }}\nexport component App() {{ row }}"
                ),
            ] {
                let source = format!(
                    "struct Bounds {{ width: Size }}\nenum Resize {{ Track(Size), Named(bounds: Bounds) }}\n\
                     const ceiling: Length = 40px\n\
                     action dispatch({signature})\n{boundary}"
                );
                let output = package("app", &source);
                if portable {
                    assert!(
                        output.fretb.is_some(),
                        "{source}\n{:#?}",
                        output.diagnostics
                    );
                    clean(&output);
                } else {
                    assert!(
                        output.fretb.is_none(),
                        "unexpected host payload in {source}"
                    );
                    rejects(&output, "E205", "Size in a host action payload");
                }
            }
        }
    }

    for sizing in [
        ".fit",
        ".fill",
        "fr(1)",
        "fr(2)",
        "flex_fit(1)",
        "clamp(12px, .fit, 60px)",
        "24px + 2rem",
    ] {
        let source = format!(
            r#"
component Gauge() {{
    event resize(Size)
    row(w: 120px) {{
        frame(w: {sizing}) as part handle {{ on click => emit self::resize({sizing}) }}
    }}
}}
export component App() {{ Gauge }}
"#
        );
        let output = package("app", &source);
        clean(&output);
        assert!(output.fretb.is_some(), "{source}");
    }
}

#[test]
fn action_size_check_follows_static_provenance_to_the_emitted_value() {
    let source = r#"
struct Bounds { width: Size = .fit, height: Size = 24px }
action send(Size)
export component App() {
    let bounds: Bounds = {}
    button(a11y_label: "Send") { on click => emit send(VALUE) }
}
"#;
    for value in ["bounds.height", "true ? bounds.height : bounds.width"] {
        clean(&package("app", &source.replace("VALUE", value)));
    }
    for value in ["bounds.width", "false ? bounds.height : bounds.width"] {
        rejects(
            &package("app", &source.replace("VALUE", value)),
            "E205",
            "Size in a host action payload",
        );
    }
}

#[test]
fn skin_variant_diagnostic_counts_past_u16() {
    let parameters = (0..16)
        .map(|index| format!("p{index}: Bool = false"))
        .collect::<Vec<_>>()
        .join(", ");
    let output = package(
        "app",
        &format!("skin Variants({parameters}) {{ bg: #fff }}"),
    );
    rejects(&output, "E416", "65536 variants");
}

#[test]
fn composed_skins_apply_the_lut_budget_to_each_table() {
    let source = r#"
tokens T { a: Color = #aaa; b: Color = #888 }
export component App() { row(skin: [Selection, Chrome]) }
skin Selection(active: Bool = false, flagged: Bool = false, pinned: Bool = false) {
    when active && .hover && .pressed && .disabled && .selected && .checked { bg: $T.a }
}
skin Chrome(compact: Bool = false, tinted: Bool = false, raised: Bool = false) {
    ...RtlPaint
    when raised && .hover && .invalid && .open && .active && .focused { opacity: 0.5 }
}
skin RtlPaint { when .rtl { bg: $T.b } }
"#;
    let independent_tables = package("app", source);
    clean(&independent_tables);
    assert!(independent_tables.fretb.is_some());
    let exceeded = package(
        "app",
        &source.replace("when raised", "when raised && .rtl && .focus_visible"),
    );
    for axis in [
        "1024 entries",
        "512 entries",
        "Chrome",
        "raised (2)",
        ".hover",
        ".invalid",
        ".rtl",
        ".focus_visible",
    ] {
        rejects(&exceeded, "E416", axis);
    }
}

const KNOB: &str = r#"{
    "schema": 1, "package": "studio", "key": "Knob", "positional": "gain",
    "properties": [
        {"key":"gain","type":"Number","nullable":false,"required":true,"modes":["fixed","read","write"],"aliases":["dial-gain"]},
        {"key":"instant","type":"Duration","nullable":false,"modes":["fixed"]},
        {"key":"rotation","type":"Angle","nullable":false,"modes":["fixed","read"]},
        {"key":"mode","type":"KnobMode","nullable":false,"modes":["fixed","read"]}
    ],
    "property_coercions": [{"property":"instant","runtime":"duration_ms","conversion":"duration-to-ms"}],
    "parts": [{"id":"dial","min":1,"max":1,"placement":"child"}],
    "events": [
        {"key":"change","payload":{"kind":"value","type":"Number","nullable":false}},
        {"key":"commit","payload":{"kind":"fields","fields":[
            {"name":"amount","type":"Number","nullable":false},
            {"name":"from_drag","type":"Bool","nullable":false}
        ]}}
    ],
    "outputs": [
        {"key":"value","type":"Number","visibility":"public","use":"value"},
        {"key":"active","type":"Bool","visibility":"public","use":"paint"}
    ],
    "variants": [{"id":"KnobMode","cases":[{"name":"fine"}]}],
    "types": []
}"#;

#[test]
fn toast_slot_tones_support_indexed_card_paint() {
    let source = r#"
tokens ToastColors as toast {
    danger: Color = #ff0000
    neutral: Color = #ffffff
}
export component Main() wraps headless::ToastViewport {
    out tones: List<String>? = &deck.slot_tones
    col &deck {
        for i in [0, 1, 2] key i {
            frame(bg: (&deck.slot_tones?.[i] ?? "neutral") == "danger" ? $toast.danger : $toast.neutral) @wire(headless::ToastViewport::Item) as export part item
        }
    }
}
"#;
    let output = package("app", source);
    clean(&output);
    Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    rejects(
        &package("app", &source.replace("List<String>?", "List<Int>?")),
        "E205",
        "expression type",
    );
}

#[test]
fn custom_catalog_types_values_and_emits_native_event_field_names() {
    let source = r#"
export component App(duration: Duration = 75ms) {
    event updated(Number)
    event committed(amount: Number, drag: Bool)
    out reading: Number = &knob.value
    col {
        Knob &knob(dial_gain: 0.25, instant: 75ms, rotation: 45deg, mode: .fine) {
            on change(next) => emit self::updated(next)
            on commit(next, drag) => emit self::committed(amount: next, drag: drag)
            row as part dial
        }
    }
}
"#;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        "[package]\nname='ui'\nversion='1.0.0'\nrole='app'\nentry='src/ui.fret'\n",
    );
    fs.insert_text("ui/src/ui.fret", format!("@fret(1)\n{source}"));
    let catalog = fret_compiler::catalog::ControlCatalog::from_json(KNOB).unwrap();
    let options = CompileOptions::default();
    let override_output =
        fret_compiler::compile_package_with_catalog(&fs, "ui", None, &options, &catalog);
    assert!(
        override_output.diagnostics.is_empty(),
        "{:?}",
        override_output.diagnostics
    );
    fs.insert_text("ui/fret.toml", "[package]\nname='ui'\nversion='1.0.0'\nrole='app'\nentry='src/ui.fret'\n[controls]\ncatalog='schemas/controls.fret-controls.json'\n");
    fs.insert_text("ui/schemas/controls.fret-controls.json", KNOB);
    let output = compile_package(&fs, "ui", None, &options);
    clean(&output);
    let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    assert_eq!(
        rom_event_fields(&bundle),
        [
            ("App", None, 0),
            ("App", Some("amount"), 0),
            ("App", Some("from_drag"), 1),
        ]
    );
    assert_eq!(output.fretb, override_output.fretb);

    for (before, after, message) in [
        ("dial_gain: 0.25", r#"dial_gain: "high""#, "expression type"),
        ("dial_gain: 0.25", "speed: 1.0", "unknown property `speed`"),
        ("dial_gain: 0.25, ", "", "requires property `gain`"),
        ("row as part dial", "row", "requires part `dial`"),
        ("&knob.value", "&knob.active", "unknown output `active`"),
        (
            "commit(next, drag)",
            "commit(moved: drag)",
            "unknown event payload field",
        ),
        (
            "event updated(Number)",
            "event updated(Bool)",
            "expression type",
        ),
        ("mode: .fine", "mode: .coarse", "unknown `KnobMode` case"),
        ("instant: 75ms", "instant: -75ms", "expects Duration"),
        (
            "instant: 75ms",
            "instant: duration",
            "requires a fixed value",
        ),
    ] {
        fs.insert_text(
            "ui/src/ui.fret",
            format!("@fret(1)\n{}", source.replace(before, after)),
        );
        let result = compile_package(&fs, "ui", None, &options);
        assert!(result.fretb.is_none());
        assert!(
            result
                .diagnostics
                .iter()
                .any(|issue| issue.severity == Severity::Error && issue.message.contains(message)),
            "{after}\n{:?}",
            result.diagnostics
        );
    }
}

#[test]
fn sortable_container_preview_target_preserves_distinct_item_and_container_key_domains() {
    let valid_source = r#"
struct StartEv { key: Int; container: String? }
struct MoveEv { key: Int; from_c: String?; to_c: String? }
action started(StartEv)
action moved(MoveEv)
action reordered(MoveEv)
action cancelled(StartEv)
export component App() {
    sortable(preview_target: "done") {
        on drag_start(key: k, container: c, index: i) => emit started({ key: k, container: c })
        on drag_over(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit moved({ key: k, from_c: fc, to_c: tc })
        on reorder(key: k, from_container: fc, to_container: tc, from_index: fi, to_index: ti, edge: e) =>
            emit reordered({ key: k, from_c: fc, to_c: tc })
        on cancel(key: k, container: c, index: i) => emit cancelled({ key: k, container: c })
        row {
            col(item_key: "todo") @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(item_key: 1) @wire(headless::Sortable::SortableItem) as part sortable_item
                frame(item_key: 2) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
            col(item_key: "done") @wire(headless::Sortable::SortableList) as part sortable_list
        }
    }
}
"#;
    clean(&package("app", valid_source));

    // Prove item key stayed statically `Int` (not degraded to `Unknown`):
    // passing `k` where `String` is expected must be rejected by the typechecker.
    let wrong_item_type = r#"
action started(String)
export component App() {
    sortable(preview_target: "done") {
        on drag_start(key: k, container: c, index: i) => emit started(k)
        row {
            col(item_key: "todo") @wire(headless::Sortable::SortableList) as part sortable_list {
                frame(item_key: 1) @wire(headless::Sortable::SortableItem) as part sortable_item
            }
            col(item_key: "done") @wire(headless::Sortable::SortableList) as part sortable_list
        }
    }
}
"#;
    rejects(&package("app", wrong_item_type), "E205", "");
}

#[test]
fn intrinsic_lengths_reject_policy_values_before_emission() {
    for key in [
        "gap",
        "pad",
        "margin_start",
        "inset_top",
        "radius",
        "offset_inline",
        "min",
        "font_size",
        "stroke_width",
    ] {
        for policy in [".unbounded", ".fit", ".fill", "1fr"] {
            let element = if key == "stroke_width" { "icon" } else { "row" };
            let out = package(
                "app",
                &format!("export component App() {{ {element}({key}: {policy}) }}"),
            );
            rejects(&out, "E205", "");
        }
    }
    for expr in [
        "2dp + 1fr",
        "clamp(2dp, 3dp, null)",
        "clamp(1fr, 2dp, 4dp)",
        "clamp(2dp, .fit, .unbounded)",
        "clamp(0dp, 2dp, .fill)",
        "min(2dp,1fr)",
        "clamp(1dp, 2dp)",
    ] {
        rejects(
            &package(
                "app",
                &format!("export component App() {{ row(gap: {expr}) }}"),
            ),
            "E205",
            "",
        );
    }
    for policy in [".unbounded", ".fit", ".fill", "1fr"] {
        rejects(
            &package(
                "app",
                &format!("export component App() {{ row(pad: {{ start: {policy} }}) }}"),
            ),
            "E205",
            "",
        );
    }
    for decl in [
        "let bound: UpperBound = .unbounded; let min_w: Length = 2dp + bound",
        "let min_w: Length = .unbounded",
        "let min_w: Length = 1fr",
        "let min_w: Size = .unbounded",
        "let width: Size = .fit; let min_w: Length = width",
    ] {
        rejects(
            &package("app", &format!("export component App() {{ {decl}; row }}")),
            "E205",
            "",
        );
    }
}

#[test]
fn failed_binding_poison_is_local_and_blocks_the_entire_artifact() {
    let out = package(
        "app",
        r#"
        fn space(n: Number) -> Length { n * 1dp }
        export component App() {
            let broken: Length = true
            let dependent = space(broken.bad + 2.0)
            row(gap: dependent, pad: 4dp)
        }
        export component Healthy() { row(w: 20dp, gap: 3dp) }
    "#,
    );
    rejects(&out, "E205", "expected Length");
    assert_eq!(
        out.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count(),
        1,
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn reusable_lengths_widen_to_either_policy_but_never_narrow() {
    let source = r#"
    fn spacing(n: f32) -> Length { n * 1dp }
    fn bounded(x: Length, limit: UpperBound) -> Length { clamp(0px,x,limit) }
    export component App() { row(w: spacing(2.0), gap: bounded(spacing(3.0), .unbounded), pad: bounded(50%, spacing(8.0))) }
    "#;
    let ok = package("app", source);
    assert!(ok.fretb.is_some(), "{:?}", ok.diagnostics);
    rejects(
        &package("app", &source.replace("clamp(0px,x,limit)", "limit")),
        "E205",
        "expected Length",
    );
}

#[test]
fn host_properties_enforce_scalar_and_source_nullability() {
    for props in [
        "z_index: false",
        "display: true",
        "gap: null",
        "gap: x",
        "min: 20px",
        "max: .unbounded",
        "border: {width: cap, color: #fff}",
        "border: {width: .unbounded, color: #fff}",
        "pad: {start: b ? .fit : .fill}",
        "pad: {start: match b {true => 1fr, false => 2px}}",
        "pad: {...bad}",
        "border: edge",
    ] {
        let out = package(
            "app",
            &format!(
                "export component App(b: Bool) {{ let x: Length? = null; let cap: UpperBound = .unbounded; let bad = {{ start: cap }}; let edge = {{width: cap}}; row({props}) }}"
            ),
        );
        rejects(&out, "E205", "");
    }
}

#[test]
fn upper_bound_has_no_nullable_encoding() {
    for expr in ["b ? .unbounded : null", "cap ?? 20dp", "cap == null"] {
        rejects(
            &package(
                "app",
                &format!(
                    "export component App(b: Bool,cap:UpperBound) {{ let bad = {expr}; row }}"
                ),
            ),
            "E205",
            "UpperBound",
        );
    }
    rejects(
        &package(
            "app",
            "fn capped(x: Length, cap: UpperBound?) -> Length = clamp(10px, x, cap ?? 30px)\nexport component App() { row(gap: capped(60px, .unbounded)) }",
        ),
        "E205",
        "UpperBound",
    );
    rejects(
        &package(
            "app",
            "export component App() { let bad: Length? = .unbounded; row }",
        ),
        "E205",
        "",
    );
}

#[test]
fn size_algebra_checks_each_operand_before_emit() {
    for expr in [
        "clamp(1dp, .fit, 2fr)",
        "clamp(1dp, .auto, 5dp)",
        "clamp(1dp, flex_fit(1), 5dp)",
        "min(1fr, 30px)",
        "min(fr(1), fr(2))",
        "max(.fit, 2px)",
        "lerp(1fr, 2dp, 0.5)",
        "remap(1, 0, 2, 1dp, .unbounded)",
    ] {
        rejects(
            &package(
                "app",
                &format!("export component App() {{ row(w: {expr}) }}"),
            ),
            "E205",
            "",
        );
    }
    for slot in ["gap", "w"] {
        rejects(
            &package(
                "app",
                &format!("export component App() {{ row({slot}: clamp(10px, 3px, 5px)) }}"),
            ),
            "E215",
            "",
        );
    }
    for expr in [
        "min(1dp, 0)",
        "min(0, 1dp)",
        "0 + 1dp",
        "1dp + 0",
        "clamp(0, bound(2dp), 5dp)",
        "cap()",
        "clamp(0, 30dp, id::<UpperBound>(0))",
    ] {
        clean(&package(
            "app",
            &format!(
                "fn id<T>(x: T) -> T = x\nfn bound(x: Length) -> Size = x\nfn cap(x: UpperBound = 0) -> Length = clamp(0px, 20px, x)\nexport component App() {{ row(w: {expr}) }}"
            ),
        ));
    }
}

#[test]
fn length_results_consider_every_operand_and_preserve_independent_errors() {
    for expr in [
        "min(2dp, 50%)",
        "max(50%, 2dp)",
        "clamp(1dp, 50%, .unbounded)",
    ] {
        rejects(
            &package(
                "app",
                &format!(
                    "export component App() {{ let a: NonPercentLength = {expr}; row(gap: a) }}"
                ),
            ),
            "E205",
            "NonPercentLength",
        );
    }
    let out = package(
        "app",
        "export component App() { let broken: Int = true; let xs: List<Int> = [broken, 1]; row(gap: clamp(broken, 1fr, 2px)) }",
    );
    let errors = out
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 2, "{errors:?}");
    rejects(&out, "E205", "invalid clamp operand");
    assert!(!errors.iter().any(|d| d.message.contains("unresolved")));
}

#[test]
fn opaque_style_projection_cannot_escape_through_option_or_spread() {
    for expr in ["t?.font_size", "{...t}", "id::<Style?>(t)?.font_size"] {
        rejects(
            &package(
                "app",
                &format!(
                    "type Style = TextStyle\nfn id<T>(x: T) -> T = x\nexport component App(t: Style?) {{ let x = {expr}; row }}"
                ),
            ),
            "E205",
            "opaque",
        );
    }
}

#[test]
fn upper_bound_rejects_nullable_tests_and_patterns() {
    for source in [
        "export component Main(cap:UpperBound) { match cap { null => { row() } _ => { col() } } }",
        "fn empty<T>(x:T)->Bool = match x { null => true, _ => false }\nexport component Main(cap:UpperBound){row(visible:empty(cap))}",
    ] {
        rejects(&package("app", source), "E205", "UpperBound");
    }
    rejects(
        &package(
            "app",
            "export component Main(cap:UpperBound) {row(visible:cap == true)}",
        ),
        "E205",
        "comparison",
    );
    for expr in [
        "cap == n",
        "n != cap",
        "match cap { null => false, _ => true }",
        "match (cap, b) { (null, _) => false, _ => true }",
    ] {
        rejects(
            &package(
                "app",
                &format!(
                    "export component Main(cap: UpperBound,n: Length?,b: Bool) {{ row(visible: {expr}) }}"
                ),
            ),
            "E205",
            "UpperBound",
        );
    }
}
#[test]
fn arithmetic_requires_present_compatible_operands() {
    for expr in ["-x", "x + 2dp", "1dp + true", "1dp + 1", "2dp * x"] {
        rejects(
            &package(
                "app",
                &format!("export component Main(x: Length?) {{ row(gap: {expr}) }}"),
            ),
            "E205",
            "",
        );
    }
    clean(&package(
        "app",
        "export component Main(x: Length?) { row(gap: (x ?? 0dp) + 2dp) }",
    ));
}
#[test]
fn interpolation_requires_non_percent_endpoints() {
    clean(&package(
        "app",
        "export component Main(t:Number){row(scale:lerp(0,1,t),scale_x:remap(t,0,1,0,2),gap:lerp(0,10dp,t))}",
    ));
    for expr in [
        "lerp(10%,50%,t)",
        "remap(t,0,1,10%,50%)",
        "lerp(x,2dp,t)",
        "lerp(id(10%),2dp,t)",
    ] {
        rejects(
            &package(
                "app",
                &format!(
                    "fn id<T>(x:T)->T = x\nexport component Main(t: Number,x:Length) {{ row(gap: {expr}) }}"
                ),
            ),
            "E205",
            "NonPercentLength",
        );
    }
}
#[test]
fn zero_waits_for_call_constraints() {
    for expr in [
        "min(0,1dp)",
        "min(1dp,0)",
        "clamp(0,2dp,.unbounded)",
        "pick(0,v)",
        "pick(v,0)",
        "pick::<Length>(0,0)",
        "defaulted()",
    ] {
        clean(&package(
            "app",
            &format!(
                "fn pick<T>(a:T,b:T)->T=a\nfn defaulted(a:Length=0)->Length=a\nexport component Main(v: Length) {{ let x = {expr}; row(gap:x) }}"
            ),
        ));
    }
}
#[test]
fn clamp_order_resolves_alias_and_zero() {
    for expr in [
        "clamp(lo,v,5dp)",
        "clamp(lo + 1dp,v,10dp)",
        "clamp(10dp,v,0)",
        "clamp(v,2dp,8dp)",
    ] {
        let out = package(
            "app",
            &format!("export component Main(v: Length) {{ let lo = 10dp; row(gap: {expr}) }}"),
        );
        rejects(&out, "E215", "");
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "E215" && d.suggestion.is_some())
        );
    }
}
#[test]
fn shadow_poison_preserves_independent_layers() {
    let out = package(
        "app",
        "export component Main() { let bad: Length = true; col { row(box_shadow: bad); row(box_shadow: [bad, true]) } }",
    );
    rejects(&out, "E205", "invalid box_shadow layer");
    assert_eq!(
        out.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count(),
        2,
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn delegated_bounds_use_the_controller_contract() {
    for expr in ["0", "lo+1", "lo"] {
        clean(&package(
            "app",
            &format!(
                "component Surface(lo: Number) {{ row(min:{expr}) {{ row @wire(headless::Slider::Track); row @wire(headless::Slider::Thumb) }} }}\nexport component App(lo: Number) wraps headless::Slider {{ Surface(lo: lo) }}"
            ),
        ));
    }
    rejects(
        &package("app", "export component Main(lo:Number) { row(min:lo+1) }"),
        "E205",
        "",
    );
}

#[test]
fn structured_domains_reject_bad_sources_before_emit() {
    for prop in [
        "bg:false",
        "text_style:true",
        "text_style:{unknown:1}",
        "transform:{pivot:(true,1.0)}",
        "transform:{x:.unbounded}",
        "line_height:12%",
        "outline:{width:.unbounded,color:#fff}",
        "text_outline:{width:true,color:#fff}",
        "display:k",
        "display:42u64",
        "display:b ? k : .auto",
        "outline:bad",
        "transform:{...bad}",
        "pad:{start:1px,left:2px}",
        "pad:{...bad}",
        "border:{style:.fit}",
    ] {
        rejects(
            &package(
                "app",
                &format!(
                    "export component Main(b:Bool) {{ let k=.fit; let bad={{width:.unbounded}}; row({prop}) }}"
                ),
            ),
            "E205",
            "",
        );
    }
}

#[test]
fn loader_rejects_retargeted_builtin_bindings() {
    use fret_compiler::blake3_128_domain;
    use fret_loader::{
        DOMAIN_CONTENT, DagOwnerKind, FRETB_DIGEST_OFFSET, FRETB_HEADER_LEN, MountProfile,
        ROM_BINDING_LEN, RomOwnerHeader, RomTree, verify_fretb_envelope,
    };
    for (source, from, to) in [
        ("row(visible:true,bg:.transparent)", "visible", "bg"),
        ("row &min(z_index:1)", "z_index", "min"),
        (
            "row(pad:{top:1px},text_style:{font_weight:400})",
            "pad",
            "text_style",
        ),
        (
            "text(\"a\",key:42u64,text_style:{font_weight:400})",
            "key",
            "text_style",
        ),
    ] {
        let out = package("app", &format!("export component Main(){{ {source} }}"));
        clean(&out);
        let mut bytes = out.fretb.unwrap();
        let bundle = Bundle::verify(&bytes, BundleRole::App, None);
        let strings = SafeBytes::new(bundle.require_section(SectionKind::StringAndSymPool));
        let count = strings.u32_le(0).unwrap() as usize;
        let symbol = |name: &str| {
            (0..count)
                .find(|i| {
                    let off = strings.u32_le(32 + i * 8).unwrap() as usize;
                    let len = strings.u32_le(36 + i * 8).unwrap() as usize;
                    strings.slice(32 + count * 8 + off, len) == Some(name.as_bytes())
                })
                .unwrap() as u32
        };
        let mut rom = &bundle.require_section(SectionKind::TemplateRom)[16..];
        let owner = RomOwnerHeader::read(&mut rom, DagOwnerKind::AppComponent).unwrap();
        let mut tree = RomTree::new(&mut rom, owner.binding_count).unwrap();
        for _ in 0..tree.record_count() {
            tree.read_record().unwrap();
        }
        let slot = rom
            .as_chunks::<ROM_BINDING_LEN>()
            .0
            .iter()
            .take(owner.binding_count)
            .find(|row| SafeBytes::new(*row).u32_le(0) == Some(symbol(from)))
            .unwrap();
        let offset = slot.as_ptr() as usize - bytes.as_ptr() as usize;
        let dest = symbol(to).to_le_bytes();
        bytes[offset..offset + 4].copy_from_slice(&dest);
        let digest = blake3_128_domain(
            DOMAIN_CONTENT,
            &bytes[..FRETB_DIGEST_OFFSET],
            &bytes[FRETB_HEADER_LEN..],
        );
        bytes[FRETB_DIGEST_OFFSET..FRETB_HEADER_LEN].copy_from_slice(&digest);
        assert!(
            verify_fretb_envelope(
                &bytes,
                None,
                &MountProfile::default(),
                blake3_128_domain,
                |_, _| false
            )
            .is_err(),
            "{from} -> {to}"
        );
    }
}

#[test]
fn property_domain_matrix_rejects_incompatible_sources() {
    use fret_loader::schema::{BuiltinProp, PropertyDomain as D};
    for (domain, host, key, value) in [
        (D::Size, "row", "w", "true"),
        (D::Number, "row", "scale", "true"),
        (D::Keyword, "row", "display", "42u64"),
        (D::Record, "row", "outline", "false"),
        (D::Toggle, "row", "wrap", "2dp"),
        (D::Int, "row", "z_index", "true"),
        (D::Bool, "row", "visible", "2dp"),
        (D::Length, "row", "gap", "true"),
        (D::NonPercentLength, "text", "letter_spacing", "20%"),
        (D::Insets, "row", "pad", "true"),
        (D::Skin, "row", "skin", "true"),
        (D::Paint, "row", "bg", "true"),
        (D::Opacity, "row", "opacity", "true"),
        (D::Color, "row", "border_color", "true"),
        (D::Gradient, "row", "border_gradient", "true"),
        (D::Radius, "row", "radius", "true"),
        (D::Ratio, "row", "corner_smoothing", "true"),
        (D::Shadows, "row", "box_shadow", "true"),
        (D::Contextual, "row", "clip_path", "true"),
        (D::String, "row", "lang", "true"),
        (D::Angle, "row", "rotate", "true"),
        (D::RatioScale, "row", "line_height", "12.0"),
        (D::TextStyle, "row", "text_style", "true"),
        (D::References, "row", "labelled_by", "true"),
        (D::U64, "row", "forward_focus", "true"),
        (D::Cursor, "row", "cursor", "true"),
        (D::Key, "row", "key", "true"),
        (D::Tracks, "grid", "cols", "true"),
        (D::Tolerance, "grid_lanes", "fit_tolerance", "true"),
        (D::RichText, "rich_text", "rich", "true"),
        (D::AssetImage, "image", "src", "true"),
        (D::AssetIcon, "icon", "icon", "true"),
    ] {
        assert_eq!(
            BuiltinProp::from_name(key).map(BuiltinProp::domain),
            Some(domain)
        );
        let source = format!("export component Main(){{ {host}({key}:{value}) }}");
        let out = package("app", &source);
        let code = if domain == D::Skin { "E416" } else { "E205" };
        assert!(out.fretb.is_none(), "{source}");
        assert!(
            out.diagnostics.iter().any(|d| d.code == code
                && d.severity == Severity::Error
                && d.span.is_some_and(|(start, end)| start < end)),
            "{source}: {:?}",
            out.diagnostics
        );
    }
    // These two domains occur in signatures without a standalone property.
    for ty in ["UpperBound", "Duration"] {
        rejects(
            &package(
                "app",
                &format!("export component Main(){{ let bad:{ty}=true; row }}"),
            ),
            "E205",
            ty,
        );
    }
}

#[test]
fn compiler_does_not_depend_on_stack_outlining() {
    let mut dirs = vec![std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    let mut files = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            if entry.file_type().unwrap().is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                files += 1;
                let source = std::fs::read_to_string(&path).unwrap();
                let compact: String = source.chars().filter(|c| !c.is_whitespace()).collect();
                assert!(
                    !compact.contains("inline(never)"),
                    "use a heap worklist in {}",
                    path.display()
                );
            }
        }
    }
    assert!(files > 0);
}

#[test]
fn adversarial_nesting_fits_one_mib_stack() {
    std::thread::Builder::new()
        .stack_size(1024 * 1024)
        .spawn(|| {
            check_adversarial_packages();
            check_shared_expressions();
            check_shared_consumers();
            check_default_sharing();
            check_dag_locations();
            // Exercise compound drop glue beyond the parser's syntax ceiling.
            use fret_compiler::sema::ConstValue as V;
            let mut value = V::Length {
                unit_tag: fret_compiler::sema::types::LENGTH_UNIT_PERCENT,
                value_bits: 1,
            };
            for _ in 0..8192 {
                value = V::List(vec![value]);
            }
            assert!(value.contains_percent_length());
            let copy = value.clone();
            assert_eq!(value.digest(), copy.digest());
            use std::hash::{Hash, Hasher};
            let hash = |v: &V| {
                let mut h = std::hash::DefaultHasher::new();
                v.hash(&mut h);
                h.finish()
            };
            assert_eq!(hash(&value), hash(&copy));
            drop((value, copy));
        })
        .unwrap()
        .join()
        .unwrap();
}

fn check_shared_expressions() {
    let chain = |param: &str, seed: &str, step: &str, depth: usize, tail: &str, entry: &str| {
        let mut source = format!("fn chain({param}) -> Int {{\nlet v0 = {seed}\n");
        for i in 1..=depth {
            let rhs = step.replace('$', &format!("v{}", i - 1));
            source.push_str(&format!("let v{i} = {rhs}\n"));
        }
        format!("{source}{tail}\n}}\nexport component Main{entry}")
    };
    for n in [8, 30] {
        let source = chain(
            "x: Int",
            "x",
            "$ + abs($)",
            n,
            &format!("v{n}"),
            "(x: Int) { let total = chain(x); row }",
        );
        let output = package("app", &source);
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        let bundle = Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
        let dags = SafeBytes::new(bundle.require_section(SectionKind::FlatExprDag));
        assert_eq!(dags.u32_le(4), Some((2 * n + 1) as u32));
    }
    let zero = chain(
        "",
        "0",
        "$ + $",
        256,
        "v256",
        "() { let total = chain(); row }",
    );
    assert_single_int(&package("app", &zero), 0);
    let dynamic = "(x: Int?) { let total = chain(x); row }";
    let diamond = "$ + ($ + 1)";
    let asymmetric = package(
        "app",
        &chain("x: Int?", "x ?? 0", diamond, 32, "v32", dynamic),
    );
    assert!(asymmetric.fretb.is_some(), "{:?}", asymmetric.diagnostics);

    let folded = package(
        "app",
        &chain(
            "",
            "2",
            diamond,
            8,
            "abs(v8)",
            "() { let total = chain(); row }",
        ),
    );
    assert_single_int(&folded, 767);

    rejects(
        &package(
            "app",
            &chain("x: Int?", "1", "(x ?? 0) + $", 260, "abs(v260)", dynamic),
        ),
        "E611",
        "256-operation",
    );

    let source = chain(
        "x: Int",
        "x",
        "$ + $",
        30,
        "v30",
        "(x: Int, y: Int = chain(x)) { row }",
    );
    let output = package("app", &source);
    assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
    let api = output.public_interface.unwrap();
    let entry = api.entry(".", "Main").unwrap();
    let fingerprint = entry.parameters["y"]
        .default_fingerprint
        .as_deref()
        .unwrap();
    assert!(!fingerprint.ends_with(":expression-only"), "{fingerprint}");
}

fn assert_single_int(folded: &CompileOutput, expected: u64) {
    assert!(folded.fretb.is_some(), "{:?}", folded.diagnostics);
    let bundle = Bundle::verify(folded.fretb.as_deref().unwrap(), BundleRole::App, None);
    let pool = SafeBytes::new(bundle.require_section(SectionKind::StringAndSymPool));
    let constants = 32
        + 8 * pool.u32_le(0).unwrap() as usize
        + pool.u32_le(4).unwrap() as usize
        + 4 * pool.u32_le(8).unwrap() as usize;
    assert_eq!(pool.u32_le(12), Some(1));
    assert_eq!(pool.u16_le(constants), Some(fret_loader::TY_INT_ID));
    assert_eq!(pool.u64_le(constants + 8), Some(expected));
}

fn check_shared_consumers() {
    let bindings = |seed: &str, step: &str, n: usize| {
        let mut source = format!("let v0 = {seed}\n");
        for i in 1..=n {
            source.push_str(&format!(
                "let v{i} = {}\n",
                step.replace('$', &format!("v{}", i - 1))
            ));
        }
        format!("{source}v{n}\n")
    };
    let lengths = bindings("1dp", "$ + $", 30);
    let computed = bindings("seed", "flag ? $ : $", 7);
    for source in [
        format!(
            "fn chain() -> Length {{\n{lengths}}}\nexport component Main() {{ let total = chain(); row }}"
        ),
        format!(
            "export component Main(flag:Bool,seed:Int) {{ computed total: Int {{\n{computed}}}\ntext(f\"{{total}}\") }}"
        ),
    ] {
        let output = package("app", &source);
        assert!(output.fretb.is_some(), "{source}: {:?}", output.diagnostics);
        Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
    }
    for (ty, params, seed, entry) in [
        (
            "TextStyle",
            ", style: TextStyle",
            "style",
            "(flag:Bool, style:TextStyle) { text(\"a\", text_style: chain(flag, style)) }",
        ),
        (
            "String",
            "",
            "\"glow\"",
            "(flag:Bool) { frame @material(chain(flag)) }",
        ),
    ] {
        for n in [4, 30] {
            let body = bindings(seed, "flag ? $ : $", n);
            let source = format!(
                "fn chain(flag: Bool{params}) -> {ty} {{\n{body}}}\nexport component Main{entry}"
            );
            let output = package("app", &source);
            if n == 4 {
                assert!(output.fretb.is_some(), "{source}: {:?}", output.diagnostics);
                Bundle::verify(output.fretb.as_deref().unwrap(), BundleRole::App, None);
            } else {
                rejects(&output, "E611", "branch depth limit");
            }
        }
    }
    let mut constants = String::from("const c0: Int = 1\n");
    for i in 1..=30 {
        constants.push_str(&format!("const c{i}: Int = c{0} + c{0}\n", i - 1));
    }
    constants.push_str("export component Main() { let total = c30; row }");
    assert_single_int(&package("app", &constants), 1 << 30);
}

fn check_default_sharing() {
    let fingerprint = |helper: &str| {
        let source =
            format!("{helper}\nexport component Main(x: Int, y: Int = helper(x)) {{ row }}");
        let output = package("app", &source);
        assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        let api = output.public_interface.unwrap();
        let value = api.entry(".", "Main").unwrap().parameters["y"]
            .default_fingerprint
            .clone()
            .unwrap();
        assert!(!value.ends_with(":expression-only"));
        value
    };
    let shared = fingerprint("fn helper(x:Int) -> Int { let t = x + 1; t + t }");
    assert_eq!(
        shared,
        fingerprint("fn helper(x:Int) -> Int = (x + 1) + (x + 1)")
    );
    assert_ne!(
        shared,
        fingerprint("fn helper(x:Int) -> Int = (x + 1) + (x + 2)")
    );
    let mut fanout = String::from("fn f0(x:Int) -> Int = x\n");
    for i in 1..=12 {
        fanout.push_str(&format!(
            "fn f{i}(x:Int) -> Int = f{0}(x) + f{0}(x) + f{0}(x) + f{0}(x)\n",
            i - 1
        ));
    }
    fanout.push_str("fn helper(x:Int) -> Int = f12(x)");
    fingerprint(&fanout);

    let mut omitted = String::from("fn d0() -> Int = 1\n");
    for i in 1..=12 {
        omitted.push_str(&format!(
            "fn d{i}(x:Int = d{0}() + d{0}()) -> Int = x\n",
            i - 1
        ));
    }
    omitted.push_str("fn helper(x:Int) -> Int = x + d12()");
    fingerprint(&omitted);

    let comp_chain = format!(
        "export component Main() {{\nlet total: Int = 0{}\ntext(f\"{{total}}\")\n}}",
        " + 0".repeat(100)
    );
    let comp_out = package("app", &comp_chain);
    assert!(comp_out.fretb.is_some(), "{:?}", comp_out.diagnostics);

    let mut comp_diamond = String::from("export component Main() {\nlet v0: Int = 0\n");
    for i in 1..=30 {
        comp_diamond.push_str(&format!("let v{i}: Int = v{} + v{}\n", i - 1, i - 1));
    }
    comp_diamond.push_str("text(f\"{v30}\")\n}");
    let diamond_out = package("app", &comp_diamond);
    assert!(diamond_out.fretb.is_some(), "{:?}", diamond_out.diagnostics);
}

fn check_dag_locations() {
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        "[package]\nname='ui'\nversion='1.0.0'\nrole='app'\nentry='src/main.fret'\n",
    );
    fs.insert_text(
        "ui/src/main.fret",
        "@fret(1)\nimport { choose } from \"./helper.fret\"\n\
         export component Main(flag:Bool,x:Int) { let result=choose(flag,x); row }",
    );
    for (n, reason) in [
        (255, "instruction limit"),
        (260, "expression depth limit"),
        (17, "branch depth limit"),
    ] {
        let mut helper =
            String::from("@fret(1)\nexport fn choose(flag:Bool,x:Int) -> Int {\nlet v0 = x\n");
        let mut rhs = String::new();
        for i in 1..=n {
            rhs = if n == 17 {
                format!("flag ? v{} : 0", i - 1)
            } else {
                format!("v{} + 1", i - 1)
            };
            helper.push_str(&format!("let v{i} = {rhs}\n"));
        }
        helper.push_str(&format!("v{n}\n}}"));
        let start = helper.rfind(&rhs).unwrap() as u32;
        fs.insert_text("ui/src/helper.fret", helper);
        let out = compile_package(&fs, "ui", None, &CompileOptions::default());
        rejects(&out, "E611", reason);
        let diag = out.diagnostics.iter().find(|d| d.code == "E611").unwrap();
        assert!(diag.path.ends_with("src/helper.fret"), "{diag:?}");
        assert_eq!(
            diag.span,
            Some((start, start + rhs.len() as u32)),
            "{diag:?}"
        );
    }
}

fn check_adversarial_packages() {
    let app = |source: &str| {
        let output = package("app", source);
        assert!(
            output.fretb.is_some(),
            "{source}: {:#?}",
            output.diagnostics
        );
        assert!(
            output
                .public_interface
                .as_ref()
                .is_some_and(|m| m.mounts().next().is_some())
        );
        output
    };
    let parser_limit = |source: &str| {
        let output = package("app", source);
        assert!(output.fretb.is_none());
        assert!(
            output.diagnostics.iter().any(|d| d.code == "E101"
                && d.severity == Severity::Error
                && d.span.is_some()
                && (d.message.contains("depth limit") || d.message.contains("chain limit"))),
            "{source}: {:#?}",
            output.diagnostics
        );
    };
    // Use a typed conversion between nested spans for the valid path.
    let span = |n, end: &str| {
        format!(
            "export component Main() {{ rich_text(rich([{}{end}{}])) }}",
            "span(\"x\", font_weight: ".repeat(n),
            ")".repeat(n)
        )
    };
    let nested = |n| {
        format!(
            "fn weight(s:RichSpan)->Int = 600\n{}",
            span(
                1,
                &format!(
                    "{}600{}",
                    "weight(span(\"y\", font_weight: ".repeat(n),
                    "))".repeat(n)
                )
            )
        )
    };
    app(&nested(28));
    parser_limit(&nested(29));
    let bad_span = span(57, "span(0)");
    let bad = package("app", &bad_span);
    rejects(&bad, "E205", "span requires non-null String text");
    let start = ("@fret(1)\n".len() + bad_span.find("span(0)").unwrap()) as u32;
    assert_eq!(bad.diagnostics[0].span, Some((start, start + 7)));
    parser_limit(&span(58, "span(0)"));
    let aliases = |n| {
        let mut alias = String::from("type T0 = Int\n");
        for i in 1..=n {
            alias.push_str(&format!("type T{i} = (((T{})?)?)?\n", i - 1));
        }
        alias.push_str(&format!("export component Main(value:T{n}) {{row}}"));
        alias
    };
    let alias = app(&aliases(127));
    assert_eq!(alias.public_interface.unwrap().types().iter().count(), 2);
    rejects(&package("app", &aliases(128)), "E216", "recursive");
    let lists = |n| {
        format!(
            "export component Main(value:{}Int{}) {{row}}",
            "List<".repeat(n),
            ">".repeat(n)
        )
    };
    let lists_ok = app(&lists(61));
    assert_eq!(
        lists_ok.public_interface.unwrap().types().iter().count(),
        62
    );
    parser_limit(&lists(62));
    let cycle = package(
        "app",
        "type A = B\ntype B = A\nstruct Bad { field: A }\nenum Broken { Payload(Bad) }\nexport component Main(b: Bad, c:Broken) {row}",
    );
    rejects(&cycle, "E216", "recursive");
    assert!(
        cycle
            .diagnostics
            .iter()
            .filter(|d| d.code == "E216")
            .count()
            >= 3
    );
    app(
        "type A = Int\ntype B = A\nstruct Good { field: B }\nenum Fixed { Payload(Good) }\nexport component Main(b: Good, c:Fixed) {row}",
    );
    // One parameter load, one shared constant, and one op per addition.
    let chain = |n: usize| {
        let mut s = String::from("fn chain(x:Int) -> Int {\nlet v0 = x\n");
        for i in 1..=n {
            s.push_str(&format!("let v{i} = v{} + 1\n", i - 1));
        }
        format!("{s}v{n}\n}}\nexport component Main(x:Int) {{let total = chain(x); row}}")
    };
    app(&chain(254));
    rejects(&package("app", &chain(255)), "E611", "256-operation");
    rejects(
        &package("app", &chain(1024)),
        "E611",
        "expression depth limit",
    );
    let choose = |n| {
        format!(
            "export fn choose(flag:Bool,x:Int) -> Int = {}x{}",
            "flag ? (".repeat(n),
            ") : 0".repeat(n)
        )
    };
    let dynamic_if = |n| {
        format!(
            "export component Main(flag:Bool) {{ {}row{} }}",
            "if flag { ".repeat(n),
            " }".repeat(n)
        )
    };
    let ternary = |n| {
        format!(
            "{}\nexport component Main(flag:Bool,x:Int) {{let result=choose(flag,x);row}}",
            choose(n)
        )
    };
    app(&ternary(16));
    let rejected = package("app", &ternary(17));
    assert!(
        rejected.fretb.is_none()
            && rejected
                .diagnostics
                .iter()
                .any(|d| d.code == "E611" && d.message.contains("expression DAG"))
    );
    clean(&package("library", &choose(16)));
    rejects(
        &package("library", &choose(17)),
        "E611",
        "branch depth limit of 16",
    );
    // Template if records are independent of the expression branch limit.
    app(&dynamic_if(16));
    app(&dynamic_if(17));
    let tree = |n| {
        format!(
            "export component Main() {{ {} row {} }}",
            "col {".repeat(n),
            "}".repeat(n)
        )
    };
    app(&tree(62));
    parser_limit(&tree(63));
    let boundary = |source: &dyn Fn(usize) -> String, max| {
        app(&source(max));
        parser_limit(&source(max + 1));
    };
    boundary(&dynamic_if, 62);
    boundary(
        &|n| {
            format!(
                "export component Main(flag:Bool) {{ {} {{ row }} }}",
                "if flag { row } else ".repeat(n)
            )
        },
        61,
    );
    boundary(
        &|n| {
            format!(
                "export component Main(flag:Bool) {{ slot content {{ {} for x in [1,2] key x {{match flag {{true => {{row}} false => {{col}} }} }} {} }} }}",
                "col { ".repeat(n),
                " }".repeat(n)
            )
        },
        58,
    );
    boundary(
        &|n| {
            format!(
                "export component Main(flag:Bool) {{slot content {{ {} match flag {{true => {{row}} false => {{col}} }} {} }} }}",
                (0..n)
                    .map(|i| format!("for x{i} in [1,2] key x{i} {{ "))
                    .collect::<String>(),
                " }".repeat(n)
            )
        },
        59,
    );
    boundary(
        &|n| {
            format!(
                "skin Panel(flag:Bool=true) {{ {} match flag {{true => {{when .pressed {{opacity:0.5}}}} _ => {{opacity:1}} }} {} }}\nexport component Main() {{row(skin:Panel())}}",
                "when .hover { ".repeat(n),
                " }".repeat(n)
            )
        },
        119,
    );
    boundary(
        &|n| {
            format!(
                "export component Main(w: Length) {{row(w:clamp(0dp,w{},100dp))}}",
                " + 1dp".repeat(n)
            )
        },
        118,
    );
    boundary(
        &|n| {
            format!(
                "export component Main() {{ let v={}1dp{};row(w:v{}) }}",
                "{part: ".repeat(n),
                "}".repeat(n),
                ".part".repeat(n)
            )
        },
        41,
    );
    check_deep_library_and_mod();
    check_syntax_limits(app, parser_limit);
}

fn check_deep_library_and_mod() {
    let compound = |n| {
        format!(
            "export const nested: {}Int{} = {}1{}\nexport component Main(x:Int=1) {{row}}",
            "List<".repeat(n),
            ">".repeat(n),
            "[".repeat(n),
            "]".repeat(n)
        )
    };
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "lib/fret.toml",
        "[package]\nname='lib'\nversion='1.0.0'\nrole='library'\n[exports]\n'.'='main.fret'\n",
    );
    fs.insert_text("lib/main.fret", format!("@fret(1)\n{}", compound(62)));
    let lib = compile_package(&fs, "lib", None, &CompileOptions::default());
    clean(&lib);
    let model = lib.public_interface.unwrap();
    assert!(model.entry(".", "Main").is_some());
    assert!(model.declaration(".", "nested").is_some());
    assert_eq!(model.types().iter().count(), 63);
    fs.insert_text("lib/main.fret", format!("@fret(1)\n{}", compound(63)));
    let rejected = compile_package(&fs, "lib", None, &CompileOptions::default());
    assert!(rejected.public_interface.is_none());
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|d| d.code == "E101" && d.message.contains("depth limit"))
    );
    fs.insert_text(
        "host/fret.toml",
        "[package]\nname='host'\nversion='1.0.0'\nrole='app'\nentry='main.fret'\n",
    );
    fs.insert_text(
        "host/main.fret",
        "@fret(1)\nexport component Host() {row as export part surface: Skin<Paint>}",
    );
    fs.insert_text(
        "patch/fret.toml",
        "[package]\nname='patch'\nversion='1.0.0'\nrole='mod'\nentry='main.fret'\n\
         [mod]\ntarget='host'\ntarget_version='>=1.0, <2.0'\n",
    );
    let mut patch =
        |n| {
            fs.insert_text("patch/main.fret",format!(
            "@fret(1)\n@mod override Host {{part surface {{when .hover {{bg: {}#fff}} }} }}",
            "true ? #000 : ".repeat(n)
        ));
            compile_package(&fs, "patch", None, &CompileOptions::default())
        };
    let valid = patch(16);
    assert!(valid.fretb.is_some(), "{:?}", valid.diagnostics);
    let rejected = patch(17);
    assert!(rejected.fretb.is_none());
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|d| d.code == "E611" && d.message.contains("expression DAG"))
    );
}

fn check_syntax_limits(app: impl Fn(&str) -> CompileOutput, parser_limit: impl Fn(&str)) {
    let tree = |n| {
        format!(
            "export component Main() {{ {} text(\"leaf\") {} }}",
            "col { row { ".repeat(n),
            " } }".repeat(n)
        )
    };
    let expr = |value: String| format!("export component Main(n: Int = {value}) {{ row }}");
    let binary = |n| expr(format!("{}1", "1 + ".repeat(n)));
    let unary = |n| expr(format!("{}1", "- ".repeat(n)));
    let call = |n| expr(format!("{}1{}", "abs(".repeat(n), ")".repeat(n)));
    let group = |n| expr(format!("{}1{}", "(".repeat(n), ")".repeat(n)));
    let branch = |n| expr(format!("{}1", "true ? 1 : ".repeat(n)));
    // Each container contributes both a node and a scope to the 128-level CST.
    let dynamic = format!(
        "extern readonly x: Int\nexport component Main() {{ let sum = x {}; row }}",
        " + 1".repeat(110)
    );
    let mixed = format!(
        "export component Main(flag:Bool) {{ {}text(\"leaf\") {} }}",
        "col { if flag { row { ".repeat(12),
        " } } }".repeat(12)
    );
    let constant = format!(
        "const total: Int = {}1\nexport component Main(n: Int = total) {{ row }}",
        "1 + ".repeat(115)
    );
    for source in [
        tree(30),
        mixed,
        binary(115),
        unary(115),
        call(38),
        group(100),
        branch(14),
        dynamic,
        constant,
    ] {
        app(&source);
    }
    for source in [
        tree(110),
        binary(220),
        unary(220),
        call(220),
        group(220),
        branch(220),
    ] {
        parser_limit(&source);
    }
}

#[test]
fn unknown_component_event_handlers_fail_in_sema_without_e608() {
    let cases = [
        // Component wrapping a headless control with no declared events.
        r#"
component WrappedCalendar() wraps headless::Calendar {
    col { text("April") }
}
export component Main() {
    state picked: String = ""
    WrappedCalendar() {
        on select_date(date) => set picked = date
    }
}
"#,
        // Component wrapping a headless control with an unrelated declared event.
        r#"
component WrappedPicker() wraps headless::DatePicker {
    event dismiss()
    col { text("Picker") }
}
export component Main() {
    state picked: String = ""
    WrappedPicker() {
        on select_date(date) => set picked = date
    }
}
"#,
        // Plain component with zero declared events and a binderless unknown event.
        r#"
component PlainCard() {
    col { text("Card") }
}
export component Main() {
    state count: Int = 0
    PlainCard() {
        on nonexistent_event => set count = count + 1
    }
}
"#,
    ];

    for source in cases {
        let output = package("app", source);
        assert!(
            output.diagnostics.iter().all(|d| d.code != "E608"),
            "unknown component event must fail in sema, never E608: {:?}",
            output.diagnostics
        );
        rejects(&output, "E408", "unknown component event");
    }

    // Valid declared events and native DOM events without binders still compile cleanly.
    let valid = package(
        "app",
        r#"
component WrappedPicker() wraps headless::DatePicker {
    event dismiss()
    col { text("Picker") }
}
component ClickableCard(...root: Props<Layout>) {
    col(...root) { text("Card") }
}
export component Main() {
    state open: Bool = true
    state clicks: Int = 0
    col {
        WrappedPicker() {
            on dismiss => set open = false
        }
        ClickableCard() {
            on click => set clicks = clicks + 1
        }
    }
}
"#,
    );
    clean(&valid);
}

#[track_caller]
fn warns(output: &CompileOutput, code: &str, message: &str) {
    assert!(
        output.diagnostics.iter().any(|d| {
            d.severity == Severity::Warning
                && d.code == code
                && d.message.contains(message)
                && d.span.is_some_and(|(start, end)| start < end)
        }),
        "expected warning {code} ({message}): {:#?}",
        output.diagnostics
    );
}

#[test]
fn code_block_multiline_line_numbers_lint_flags_multiline_code_without_lines() {
    let stub = r#"
export struct CodeLine {
    number: Int = 1,
    text: String = "",
}
export component CodeBlock(
    code: String = "",
    lines: List<CodeLine> = [],
    show_line_numbers: Bool = false,
) {
    col { text(code) }
}
"#;

    // Positive: multiline string literal `code` + `show_line_numbers: true` without `lines`.
    let bad = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 CodeBlock(code: \"line1\\nline2\", show_line_numbers: true)\n\
             }}\n"
        ),
    );
    warns(&bad, "code_block_multiline_line_numbers", "List<CodeLine>");

    // Negative: passing structured `lines:` suppresses the warning.
    let with_lines = package(
        "app",
        &format!(
            "{stub}\n\
             const snippet: List<CodeLine> = [{{ number: 1, text: \"line1\" }}, {{ number: 2, text: \"line2\" }}]\n\
             export component Main() {{\n\
                 CodeBlock(code: \"line1\\nline2\", lines: snippet, show_line_numbers: true)\n\
             }}\n"
        ),
    );
    clean(&with_lines);

    // Negative: single-line `code` with `show_line_numbers: true` is clean.
    let single_line = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 CodeBlock(code: \"single_line()\", show_line_numbers: true)\n\
             }}\n"
        ),
    );
    clean(&single_line);

    // Negative: multiline `code` with `show_line_numbers: false` is clean.
    let no_numbers = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 CodeBlock(code: \"line1\\nline2\", show_line_numbers: false)\n\
             }}\n"
        ),
    );
    clean(&no_numbers);
}

#[test]
fn tree_view_branch_missing_expand_handler_lint_flags_const_and_inline_branches() {
    let stub = r#"
export struct TreeItem {
    id: RowKey,
    label: String,
    depth: Int = 0,
    branch: Bool = false,
    expanded: Bool = false,
}
export component TreeView(items: List<TreeItem> = []) wraps headless::TreeView {
    event toggle_expand(RowKey)
    col {
        col @wire(headless::TreeView::Content) {
            for item in items key item.id {
                text(item.label)
            }
        }
    }
}
"#;

    // Positive: const items with `branch: true` and no `on toggle_expand`.
    let bad_const = package(
        "app",
        &format!(
            "{stub}\n\
             const nodes: List<TreeItem> = [\n\
                 {{ id: 1u64, label: \"src\", depth: 0, branch: true, expanded: true }},\n\
                 {{ id: 2u64, label: \"lib.rs\", depth: 1 }},\n\
             ]\n\
             export component Main() {{\n\
                 TreeView(items: nodes)\n\
             }}\n"
        ),
    );
    warns(
        &bad_const,
        "tree_view_branch_missing_expand_handler",
        "on toggle_expand",
    );

    // Positive: inline list literal with `branch: true` and no `on toggle_expand`.
    let bad_inline = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 TreeView(items: [{{ id: 1u64, label: \"src\", depth: 0, branch: true }}])\n\
             }}\n"
        ),
    );
    warns(
        &bad_inline,
        "tree_view_branch_missing_expand_handler",
        "on toggle_expand",
    );

    // Negative: `on toggle_expand` handler is attached.
    let good_handled = package(
        "app",
        &format!(
            "{stub}\n\
             const nodes: List<TreeItem> = [\n\
                 {{ id: 1u64, label: \"src\", depth: 0, branch: true, expanded: true }},\n\
             ]\n\
             export component Main() {{\n\
                 state last: RowKey = 0u64\n\
                 TreeView(items: nodes) {{\n\
                     on toggle_expand(key) => set last = key\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_handled);

    // Negative: flat items with no `branch: true`.
    let good_flat = package(
        "app",
        &format!(
            "{stub}\n\
             const flat: List<TreeItem> = [{{ id: 1u64, label: \"README.md\", depth: 0 }}]\n\
             export component Main() {{\n\
                 TreeView(items: flat)\n\
             }}\n"
        ),
    );
    clean(&good_flat);
}

#[test]
fn attached_trigger_missing_activate_lint_flags_click_triggers_and_exempts_tooltip() {
    let stub = r#"
export component Button(label: String = "", disabled: Bool = false) wraps headless::Button {
    event activate()
    row {
        on press => emit self::activate()
        text(label)
    }
}
export component IconButton(a11y_label: String = "Action", disabled: Bool = false) wraps headless::Button {
    event activate()
    row(a11y_label: a11y_label) {
        on press => emit self::activate()
    }
}
export component PopoverTrigger(attached: Bool = false) {
    row(display: attached ? .contents : .auto) { slot }
}
export component DropdownMenuTrigger(attached: Bool = false) {
    row(display: attached ? .contents : .auto) { slot }
}
export component TooltipTrigger(attached: Bool = false) {
    row(display: attached ? .contents : .auto) { slot }
}
"#;

    // Positive: PopoverTrigger(attached: true) wrapping Button without `on activate`.
    let bad_popover = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 PopoverTrigger(attached: true) {{\n\
                     Button(label: \"Inspect\")\n\
                 }}\n\
             }}\n"
        ),
    );
    warns(
        &bad_popover,
        "attached_trigger_missing_activate",
        "PopoverTrigger(attached: true)",
    );

    // Positive: DropdownMenuTrigger(attached: true) wrapping IconButton without `on activate`.
    let bad_dropdown = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 DropdownMenuTrigger(attached: true) {{\n\
                     IconButton(a11y_label: \"Menu\")\n\
                 }}\n\
             }}\n"
        ),
    );
    warns(
        &bad_dropdown,
        "attached_trigger_missing_activate",
        "DropdownMenuTrigger(attached: true)",
    );

    // Negative: Button has `on activate`.
    let good_activated = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 state open: Bool = false\n\
                 PopoverTrigger(attached: true) {{\n\
                     Button(label: \"Inspect\") {{\n\
                         on activate => set open = !open\n\
                     }}\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_activated);

    // Negative: TooltipTrigger(attached: true) opens on hover and does not need `on activate`.
    let good_tooltip = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 TooltipTrigger(attached: true) {{\n\
                     Button(label: \"Hover me\")\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_tooltip);

    // Negative: Trigger with `attached: false` owns activation itself.
    let good_unattached = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 PopoverTrigger(attached: false) {{\n\
                     Button(label: \"Inspect\")\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_unattached);

    // Negative: Enclosing PopoverRoot with two-way `open <=>` auto-opens via `wrapped_trigger`.
    let good_two_way = package(
        "app",
        &format!(
            "{stub}\n\
             export component PopoverRoot(inout open: Bool = state(false), request_open: Bool = false) {{\n\
                 col {{ slot }}\n\
             }}\n\
             export component Main() {{\n\
                 state open: Bool = false\n\
                 PopoverRoot(open <=> open) {{\n\
                     PopoverTrigger(attached: true) {{\n\
                         Button(label: \"Inspect\")\n\
                     }}\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_two_way);

    // Positive: Enclosing PopoverRoot with `request_open: true` delegates open to caller's `on activate`.
    let bad_delegated = package(
        "app",
        &format!(
            "{stub}\n\
             export component PopoverRoot(inout open: Bool = state(false), request_open: Bool = false) {{\n\
                 col {{ slot }}\n\
             }}\n\
             export component Main() {{\n\
                 state open: Bool = false\n\
                 PopoverRoot(open <=> open, request_open: true) {{\n\
                     PopoverTrigger(attached: true) {{\n\
                         Button(label: \"Inspect\")\n\
                     }}\n\
                 }}\n\
             }}\n"
        ),
    );
    warns(
        &bad_delegated,
        "attached_trigger_missing_activate",
        "PopoverTrigger(attached: true)",
    );
}

#[test]
fn click_on_headless_control_lint_flags_raw_click_without_keyboard_event() {
    // Positive: `wraps headless::Button` with `@wire(headless::Button::Trigger)` and raw `on click`.
    let bad_button = package(
        "app",
        r#"
export component BadButton() wraps headless::Button {
    event activate()
    row @wire(headless::Button::Trigger) {
        on click => emit self::activate()
        text("Run")
    }
}
"#,
    );
    warns(
        &bad_button,
        "click_on_headless_control",
        "without `on press`",
    );

    // Positive: `base_button` controller tag with raw `on click` and no `on press`.
    let bad_base_button = package(
        "app",
        r#"
export component BadBaseButton() {
    event activate()
    base_button(a11y_label: "Run") {
        on click => emit self::activate()
        text("Run")
    }
}
"#,
    );
    warns(
        &bad_base_button,
        "click_on_headless_control",
        "without `on press`",
    );

    // Negative: bare primitive `button` (no `headless::Button` controller) uses `on click`
    // for both pointer and keyboard Space/Enter activation.
    let plain_builtin_button = package(
        "app",
        r#"
export component PlainBuiltinButton() {
    event activate()
    button(a11y_label: "Run") {
        on click => emit self::activate()
        text("Run")
    }
}
"#,
    );
    clean(&plain_builtin_button);

    // Positive: `wraps headless::Toggle` with raw `on click` and no `on change`.
    let bad_toggle = package(
        "app",
        r#"
export component BadToggle(checked: Bool = false) wraps headless::Toggle {
    event toggled(Bool)
    row(checked: checked) {
        on click => emit self::toggled(!checked)
        row @wire(headless::Toggle::Trigger) {
            text("Mute")
        }
    }
}
"#,
    );
    warns(
        &bad_toggle,
        "click_on_headless_control",
        "without `on change`",
    );

    // Negative: `wraps headless::Button` uses `on press`.
    let good_button = package(
        "app",
        r#"
export component GoodButton() wraps headless::Button {
    event activate()
    row {
        on press => emit self::activate()
        text("Run")
    }
}
"#,
    );
    clean(&good_button);

    // Negative: `wraps headless::Toggle` uses `on change`.
    let good_toggle = package(
        "app",
        r#"
export component GoodToggle(checked: Bool = false) wraps headless::Toggle {
    event toggled(Bool)
    row(checked: checked) {
        on change(next) => emit self::toggled(next)
        row @wire(headless::Toggle::Trigger) {
            text("Mute")
        }
    }
}
"#,
    );
    clean(&good_toggle);

    // Negative: `wraps headless::Button` with both `on press` and `on click` does not warn.
    let good_both = package(
        "app",
        r#"
export component GoodBoth() wraps headless::Button {
    state clicks: Int = 0
    event activate()
    row {
        on press => emit self::activate()
        on click => set clicks = clicks + 1
        text("Run")
    }
}
"#,
    );
    clean(&good_both);
}

#[test]
fn overlay_open_change_bool_lint_requires_bool_payload_when_open_param_exists() {
    // Positive: regular `open` parameter with zero-arg `event open_change()`.
    let bad_regular = package(
        "app",
        r#"
export component Modal(open: Bool = false) {
    event open_change()
    col {}
}
"#,
    );
    warns(
        &bad_regular,
        "overlay_open_change_bool",
        "event open_change(Bool)",
    );

    // Positive: `inout? open` parameter with zero-arg `event open_change()`.
    let bad_relay = package(
        "app",
        r#"
export component Drawer(inout? open: Bool, default_open: Bool = false) {
    event open_change()
    col {}
}
"#,
    );
    warns(
        &bad_relay,
        "overlay_open_change_bool",
        "event open_change(Bool)",
    );

    // Positive: `inout open = state(false)` parameter with zero-arg `event open_change()`.
    let bad_local = package(
        "app",
        r#"
export component Popover(inout open: Bool = state(false)) {
    event open_change()
    col {}
}
"#,
    );
    warns(
        &bad_local,
        "overlay_open_change_bool",
        "event open_change(Bool)",
    );

    // Positive: non-Bool payload `event open_change(String)` and `event open_change(open: String)` warn too.
    let bad_string = package(
        "app",
        r#"
export component Modal(open: Bool = false) {
    event open_change(String)
    col {}
}
"#,
    );
    warns(
        &bad_string,
        "overlay_open_change_bool",
        "event open_change(Bool)",
    );

    let bad_named_string = package(
        "app",
        r#"
export component Modal(open: Bool = false) {
    event open_change(open: String)
    col {}
}
"#,
    );
    warns(
        &bad_named_string,
        "overlay_open_change_bool",
        "event open_change(Bool)",
    );

    // Negative: `event open_change(Bool)` carries the new open state.
    let good_typed = package(
        "app",
        r#"
export component Modal(open: Bool = false) {
    event open_change(Bool)
    col {}
}
"#,
    );
    clean(&good_typed);

    // Negative: named Bool payload `event open_change(open: Bool)`.
    let good_named = package(
        "app",
        r#"
export component Modal(open: Bool = false) {
    event open_change(open: Bool)
    col {}
}
"#,
    );
    clean(&good_named);

    // Negative: component without an `open` parameter is exempt.
    let good_unrelated = package(
        "app",
        r#"
export component NotAnOverlay(visible: Bool = false) {
    event open_change()
    col {}
}
"#,
    );
    clean(&good_unrelated);
}

#[test]
fn unitless_length_or_duration_prop_lint_flags_raw_scalars_and_allows_counts() {
    // Positive: exported `*_ms`, `delay`, `duration`, `timeout` (and `*_delay`, `*_duration`, `*_timeout`) recommend `Duration`.
    for (decl, name) in [
        ("delay_ms: Int = 200", "delay_ms"),
        ("delay: Int = 150", "delay"),
        ("open_delay: Number = 200.0", "open_delay"),
        ("duration: Number? = null", "duration"),
        ("reveal_duration: Int = 200", "reveal_duration"),
        ("timeout: Int = 3000", "timeout"),
        ("idle_timeout: Number = 5000.0", "idle_timeout"),
    ] {
        let out = package(
            "app",
            &format!("export component Tooltip({decl}) {{ col {{}} }}\n"),
        );
        warns(&out, "unitless_length_or_duration_prop", "Duration");
        warns(&out, "unitless_length_or_duration_prop", name);
    }

    // Positive: exported length names/suffixes as `Int` or `Number`.
    for (decl, name) in [
        ("panel_width: Int = 240", "panel_width"),
        ("width: Number = 120.0", "width"),
        ("height: Int = 48", "height"),
        ("item_height: Number? = null", "item_height"),
        ("gap: Number = 8.0", "gap"),
        ("item_gap: Int = 8", "item_gap"),
        ("margin: Int = 12", "margin"),
        ("outer_margin: Number = 12.0", "outer_margin"),
        ("radius: Number = 6.0", "radius"),
        ("card_radius: Int = 6", "card_radius"),
        ("padding: Int = 16", "padding"),
        ("inner_padding: Number = 12.0", "inner_padding"),
        ("offset: Int = 4", "offset"),
        ("scroll_offset: Number = 8.0", "scroll_offset"),
        ("inset: Int = 6", "inset"),
        ("edge_inset: Number = 10.0", "edge_inset"),
    ] {
        let out = package(
            "app",
            &format!("export component Panel({decl}) {{ col {{}} }}\n"),
        );
        warns(&out, "unitless_length_or_duration_prop", "Length");
        warns(&out, "unitless_length_or_duration_prop", name);
    }

    // Negative: typed `Duration` and `Length` parameters and unitless typographic `line_height` are clean.
    let good_typed = package(
        "app",
        r#"
export component Panel(
    delay_ms: Duration = 200ms,
    reveal_duration: Duration = 200ms,
    panel_width: Length = 240dp,
    height: Length = 48dp,
    gap: Length = 8dp,
    item_gap: Length = 8dp,
    outer_margin: Length = 12dp,
    card_radius: Length = 6dp,
    padding: Length = 16dp,
    offset: Length = 4dp,
    inset: Length = 6dp,
    line_height: Number = 1.4,
    heading_line_height: Number = 1.2,
) {
    col {}
}
"#,
    );
    clean(&good_typed);

    // Negative: allowlisted count/index/size names are clean.
    let good_counts = package(
        "app",
        r#"
export component Grid(
    max_file_size: Int = 1024,
    min_lines: Int = 1,
    max_lines: Int = 10,
    page_count: Int = 5,
    tab_index: Int = 0,
    z_index: Int = 10,
    col_span: Int = 2,
    row_span: Int = 1,
    heading_level: Int = 2,
    columns: Int = 4,
    rows: Int = 3,
) {
    col {}
}
"#,
    );
    clean(&good_counts);

    // Negative: private (non-export) component is exempt.
    let good_private = package(
        "app",
        r#"
component Internal(delay_ms: Int = 100, panel_width: Int = 200) {
    col {}
}
export component Main() { Internal() }
"#,
    );
    clean(&good_private);
}

#[test]
fn directional_icon_requires_mirror_rtl_lint_flags_omitted_mirror_rtl() {
    let stub = r#"
tokens Icons {
    arrow_left: String = "arrow_left"
    chevron_right: String = "chevron_right"
    search: String = "search"
    chevron_down: String = "chevron_down"
}
export component Icon(glyph: String = "", mirror_rtl: Bool = false) {
    icon(path: glyph, mirror_rtl: mirror_rtl)
}
export component NamedIcon(name: String = "", mirror_rtl: Bool = false) {
    icon(path: name, mirror_rtl: mirror_rtl)
}
"#;

    // Positive: Icon with directional token without `mirror_rtl:`.
    let bad_token = package(
        "app",
        &format!("{stub}\nexport component Main() {{ Icon(glyph: $Icons.arrow_left) }}\n"),
    );
    warns(
        &bad_token,
        "directional_icon_requires_mirror_rtl",
        "mirror_rtl: true",
    );

    // Positive: NamedIcon with directional string literal without `mirror_rtl:`.
    let bad_named = package(
        "app",
        &format!("{stub}\nexport component Main() {{ NamedIcon(name: \"undo\") }}\n"),
    );
    warns(
        &bad_named,
        "directional_icon_requires_mirror_rtl",
        "mirror_rtl: true",
    );

    // Positive: primitive `icon` with directional path without `mirror_rtl:`.
    let bad_primitive = package(
        "app",
        &format!(
            "{stub}\nexport component Main() {{ icon(path: \"icon://chevron_double_right\") }}\n"
        ),
    );
    warns(
        &bad_primitive,
        "directional_icon_requires_mirror_rtl",
        "mirror_rtl: true",
    );

    // Positive: hyphenated names, expanded directional icons, and local `let` / top-level `const` indirection.
    for (extra, call) in [
        ("", "NamedIcon(name: \"arrow-left\")"),
        ("", "NamedIcon(name: \"external-link\")"),
        ("", "NamedIcon(name: \"chevrons_left\")"),
        ("", "NamedIcon(name: \"chevrons-right\")"),
        ("", "NamedIcon(name: \"skip_back\")"),
        ("", "NamedIcon(name: \"skip-forward\")"),
        ("", "NamedIcon(name: \"reply\")"),
        ("", "NamedIcon(name: \"indent\")"),
        ("", "NamedIcon(name: \"outdent\")"),
        (
            "const back_icon: String = \"arrow-back\"\n",
            "NamedIcon(name: back_icon)",
        ),
        ("", "let nav = \"external_link\"; NamedIcon(name: nav)"),
    ] {
        let out = package(
            "app",
            &format!("{stub}\n{extra}export component Main() {{ {call} }}\n"),
        );
        warns(
            &out,
            "directional_icon_requires_mirror_rtl",
            "mirror_rtl: true",
        );
    }

    // Negative: explicit `mirror_rtl: true` and `mirror_rtl: false` both pass.
    let good_explicit = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 col {{\n\
                     Icon(glyph: $Icons.chevron_right, mirror_rtl: true)\n\
                     NamedIcon(name: \"redo\", mirror_rtl: false)\n\
                     icon(path: \"icon://corner_up_left\", mirror_rtl: true)\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_explicit);

    // Negative: non-directional icons do not require `mirror_rtl:`.
    let good_non_directional = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 col {{\n\
                     Icon(glyph: $Icons.search)\n\
                     Icon(glyph: $Icons.chevron_down)\n\
                     NamedIcon(name: \"check\")\n\
                 }}\n\
             }}\n"
        ),
    );
    clean(&good_non_directional);
}

#[test]
fn readonly_inout_binding_flags_literal_on_optional_relay_with_default_param() {
    let stub = r#"
export component Disclosure(
    inout? open: Bool,
    default_open: Bool = false,
) {
    col {}
}
export component RelayOnly(inout? open: Bool) {
    col {}
}
"#;

    // Positive: passing `open: true` literal to `inout? open` when `default_open` exists.
    let bad_literal = package(
        "app",
        &format!("{stub}\nexport component Main() {{ Disclosure(open: true) }}\n"),
    );
    warns(&bad_literal, "W_READONLY_INOUT_BINDING", "default_open:");

    // Negative: omitting `open` leaves the control uncontrolled cleanly.
    let good_omitted = package(
        "app",
        &format!("{stub}\nexport component Main() {{ Disclosure() }}\n"),
    );
    clean(&good_omitted);

    // Negative: passing `default_open: true` is clean.
    let good_default = package(
        "app",
        &format!("{stub}\nexport component Main() {{ Disclosure(default_open: true) }}\n"),
    );
    clean(&good_default);

    // Negative: two-way binding `open <=> is_open` is clean.
    let good_two_way = package(
        "app",
        &format!(
            "{stub}\n\
             export component Main() {{\n\
                 state is_open: Bool = false\n\
                 Disclosure(open <=> is_open)\n\
             }}\n"
        ),
    );
    clean(&good_two_way);

    // Negative: `inout? open` without a corresponding `default_open` parameter does not warn on literal.
    let good_no_default_param = package(
        "app",
        &format!("{stub}\nexport component Main() {{ RelayOnly(open: true) }}\n"),
    );
    clean(&good_no_default_param);

    // Positive: `const`, `!false`, `.dot` enums, and `[...]` list literals also warn on `inout?` relays with `default_<x>`.
    let extended_stub = r#"
export enum Mode { Auto, Manual }
export component Flagged(inout? open: Bool, default_open: Bool = false) { col {} }
export component Picker(inout? mode: Mode, default_mode: Mode = .Auto) { col {} }
export component MultiSelect(inout? selected: List<Int>, default_selected: List<Int> = []) { col {} }
export component NullablePick(inout? value: Int?, default_value: Int? = null) { col {} }
const always_open: Bool = true
"#;
    for call in [
        "Flagged(open: always_open)",
        "Flagged(open: !false)",
        "Picker(mode: .Manual)",
        "MultiSelect(selected: [1, 2])",
    ] {
        let out = package(
            "app",
            &format!("{extended_stub}\nexport component Main() {{ {call} }}\n"),
        );
        warns(&out, "W_READONLY_INOUT_BINDING", "default_");
    }

    // Negative: explicit `null` on nullable `inout?` relay does not warn.
    let good_null = package(
        "app",
        &format!("{extended_stub}\nexport component Main() {{ NullablePick(value: null) }}\n"),
    );
    clean(&good_null);
}

#[test]
fn dead_press_on_primitive_catches_bare_button_and_exempts_button_controller() {
    let package_with_lint = |source: &str| {
        let mut fs = MemoryPackageFs::new();
        fs.insert_text(
            "ui/fret.toml",
            "[package]\nname = 'ui'\nversion = '1.0.0'\nrole = 'app'\nentry = 'src/ui.fret'\n[lints]\ndead_press_on_primitive = 'warn'\n",
        );
        fs.insert_text("ui/src/ui.fret", format!("@fret(1)\n{source}"));
        compile_package(&fs, "ui", None, &CompileOptions::default())
    };

    // Positive: bare primitive `button` with `on press` warns.
    let bad = package_with_lint(
        r#"
action fire()
export component Main() {
    button(a11y_label: "Fire") {
        on press => emit fire()
    }
}
"#,
    );
    warns(&bad, "dead_press_on_primitive", "does not emit press");

    // Negative: bare primitive `button` with `on click` is clean.
    let good_click = package_with_lint(
        r#"
action fire()
export component Main() {
    button(a11y_label: "Fire") {
        on click => emit fire()
    }
}
"#,
    );
    clean(&good_click);

    // Negative: `button` as root of `wraps headless::Button` / `wraps headless::HoldButton` is exempt.
    for controller in ["Button", "HoldButton"] {
        let trigger_child = if controller == "HoldButton" {
            "row @wire(headless::HoldButton::Trigger)"
        } else {
            ""
        };
        let good_wrapped = package_with_lint(&format!(
            r#"
action fire()
export component WrappedButton() wraps headless::{controller} {{
    button(a11y_label: "Fire") {{
        on press => emit fire()
        {trigger_child}
    }}
}}
"#
        ));
        clean(&good_wrapped);
    }

    // Negative: `button` wired as `@wire(headless::Button::Trigger)` / `@wire(headless::HoldButton::Trigger)` is exempt.
    for controller in ["Button", "HoldButton"] {
        let good_wired = package_with_lint(&format!(
            r#"
action fire()
export component WiredButton() wraps headless::{controller} {{
    col(a11y_label: "Fire") {{
        button(a11y_label: "Fire") @wire(headless::{controller}::Trigger) {{
            on press => emit fire()
        }}
    }}
}}
"#
        ));
        clean(&good_wired);
    }
}

#[test]
fn slot_transfer_accepts_preview_quick_transfer_and_split_transfer_handlers() {
    let source = r#"
export component Inventory() wraps headless::SlotTransfer {
    event picked(RowKey)
    event moved(from: RowKey, to: RowKey)
    event previewed(from: RowKey, to: RowKey)
    event quick_moved(RowKey)
    event split_moved(RowKey)
    row {
        on pickup(source) => emit self::picked(source)
        on transfer(source, destination) => emit self::moved(source, destination)
        on preview(source, destination) => emit self::previewed(source, destination)
        on quick_transfer(source) => emit self::quick_moved(source)
        on split_transfer(source) => emit self::split_moved(source)
        on cancel(source) => emit self::picked(source)
        row(item_key: 1u64) @wire(headless::SlotTransfer::Slot) as part slot
    }
}
export component Main() {
    event ping()
    Inventory() {
        on preview => emit self::ping()
        on quick_transfer => emit self::ping()
        on split_transfer => emit self::ping()
    }
}
"#;
    clean(&package("app", source));
}
