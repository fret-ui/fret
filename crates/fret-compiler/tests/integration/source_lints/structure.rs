use super::*;

#[test]
fn fixed_virtual_row_extent_checks_only_bare_vertical_literals() {
    let source = r#"
tokens Density as density { row: Length = 1.5rem }
fn row_extent() -> Length = 1.5rem
export component App(adapter: VirtualAdapter<Int>, step: Length = 1.5rem, height: Number = 24.0) {
    col {
        scroll_view(w: 120dp, h: 80dp, axis: .y) {
            for item in @virtual(adapter, extent: (24dp)) { frame }
        }
        scroll_view(w: 120dp, h: 80dp, axis: .x) {
            for item in @virtual(adapter, extent: 24dp) { frame }
        }
        scroll_view(w: 120dp, h: 80dp, axis: .row) {
            for item in @virtual(adapter, extent: 24dp) { frame }
        }
        scroll_view(w: 120dp, h: 80dp, axis: .both) {
            for item, (r, c) in @virtual(adapter, row_extent: 24px, col_extent: 48dp) { frame }
        }
        tree_view(row_height: 24) { row @wire(headless::TreeView::Content) }
        tree_view(row_height: 24.0) { row @wire(headless::TreeView::Content) }
        tree_view(row_height: height) { row @wire(headless::TreeView::Content) }
    }
}
"#;
    let rule = "fixed_virtual_row_extent";
    expect_warnings(source, rule, 4);
    for extent in [
        "1.5rem",
        "$density.row",
        "step",
        "row_extent()",
        "24dp * $view.text_a11y_scale",
    ] {
        let clean = source
            .replace("(24dp)", extent)
            .replace("24px", extent)
            .replace("row_height: 24.0", "row_height: height")
            .replace("row_height: 24", "row_height: height");
        expect_warnings(&clean, rule, 0);
    }
}

#[test]
fn fixed_virtual_row_extent_checks_grid_rows_and_cell_fills() {
    let source = r#"
component VirtualGrid<T>(adapter: VirtualAdapter<T>, row_extent: Length) {
    scroll_view(w: 100%, h: 120dp, axis: .both) {
        for cell, (r, c) in @virtual(adapter, row_extent: row_extent, col_extent: 80dp) {
            slot cell(row: r, col: c)
        }
    }
}
export component App(adapter: VirtualAdapter<Int>) {
    VirtualGrid::<Int>(adapter: adapter, row_extent: 2.5rem) {
        fill cell(row: r, col: c) { frame(h: .fit) { text(f"{r}/{c}") } }
    }
}
"#;
    let rule = "fixed_virtual_row_extent";
    expect_warnings(source, rule, 0);
    expect_warnings(&source.replace("2.5rem", "40dp"), rule, 1);
    expect_warnings(&source.replace(".fit", "40px"), rule, 1);
}

#[test]
fn fixed_virtual_row_extent_checks_virtual_list_estimate_and_item_height() {
    let source = r#"
component VirtualList<T>(adapter: VirtualAdapter<T>?, estimated_extent: Length = 2.5rem) {
    scroll_view(w: 100%, h: 120dp, axis: .y) {
        if let rows = adapter {
            for item in @virtual(rows, extent: estimated_extent, capacity: 8, overscan: 0) {
                slot item(item: item)
            }
        }
    }
}
export component App(adapter: VirtualAdapter<Int>?) {
    col {
        VirtualList::<Int>(adapter: adapter, estimated_extent: 40dp) {
            fill item(item) {
                row(h: clamp(2.5rem, .fit, .unbounded)) { text(f"{item}") }
            }
        }
        VirtualList::<Int>(adapter: adapter, estimated_extent: 2.5rem) {
            fill item(item) {
                row(h: 40dp) { text(f"{item}") }
            }
        }
        VirtualList::<Int>(adapter: adapter, estimated_extent: 2.5rem) {
            fill item(item) {
                row(h: clamp(2.5rem, .fit, .unbounded)) { text(f"{item}") }
            }
        }
    }
}
"#;
    expect_warnings(source, "fixed_virtual_row_extent", 2);
}

#[test]
fn fixed_virtual_row_extent_resolves_virtual_list_identity_branches_and_decorative_children() {
    let rule = "fixed_virtual_row_extent";
    // 1. Unrelated same-name local component without @virtual must NOT trigger.
    expect_warnings(
        r#"
component VirtualList<T>(estimated_extent: Length = 2.5rem) {
    col { slot item }
}
export component App() {
    VirtualList::<Int>(estimated_extent: 40dp) {
        fill item {
            row(h: 40dp) { text("Local non-virtual component") }
        }
    }
}
"#,
        rule,
        0,
    );

    // 2. Aliased import of a virtual-list contract MUST trigger on estimate AND `if` branch,
    //    while skipping decorative non-row children (divider/spacer) and horizontal orientation.
    let virtual_list_module = r#"@fret(1)
export enum ScrollOrientation { Vertical, Horizontal }
export component VirtualList<T>(
    adapter: VirtualAdapter<T>?,
    orientation: ScrollOrientation = .Vertical,
    estimated_extent: Length = 2.5rem,
) {
    scroll_view(w: 100%, h: 120dp, axis: orientation == .Horizontal ? .x : .y) {
        if let rows = adapter {
            for item in @virtual(rows, extent: estimated_extent, capacity: 8, overscan: 0) {
                slot item(item: item)
            }
        }
    }
}
"#;
    let main_module = r#"@fret(1)
import { VirtualList as FeedList } from "./feed_list.fret"

export component App(adapter: VirtualAdapter<Int>?, compact: Bool = false) {
    col {
        FeedList::<Int>(adapter: adapter, estimated_extent: 40dp) {
            fill item(item) {
                if compact {
                    row(h: 36dp) { text(f"{item}") }
                } else {
                    row(h: clamp(2.5rem, .fit, .unbounded)) { text(f"{item}") }
                }
                frame(h: 1px, a11y: .decorative) {}
                spacer(8dp)
            }
        }
        FeedList::<Int>(adapter: adapter, orientation: .Horizontal, estimated_extent: 40dp) {
            fill item(item) {
                row(h: 40dp) { text(f"{item}") }
            }
        }
    }
}
"#;
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "ui/fret.toml",
        r#"
[package]
name = 'ui'
version = '1.0.0'
role = 'app'
entry = 'src/main.fret'
"#,
    );
    fs.insert_text("ui/src/feed_list.fret", virtual_list_module);
    fs.insert_text("ui/src/main.fret", main_module);
    let output = compile_package(&fs, "ui", None, &CompileOptions::default());
    assert!(output.fretb.is_some(), "{:#?}", output.diagnostics);
    let hits: Vec<_> = output
        .diagnostics
        .iter()
        .filter(|d| d.code == rule)
        .collect();
    assert_eq!(
        hits.len(),
        2,
        "expected exactly 2 warnings (aliased estimated_extent + if-branch fixed row h), got: {hits:#?}"
    );
}

#[test]
fn nested_scroll_missing_overscroll_checks_lexical_ancestors_and_attached_skins() {
    expect_warnings(
        r#"
skin Contained { overscroll: .contain }
skin Inherited { ...Contained }
skin Exhaustive(pass: Bool) {
    when pass { overscroll: .propagate }
    when !pass { overscroll: .contain }
}
skin Partial(pass: Bool) {
    when pass { overscroll: .contain }
}
component Separate() { scroll_view(w: 80dp, h: 80dp) }
export component App(show: Bool) {
    col {
        scroll_view(w: 240dp, h: 180dp) {
            scroll_view(w: 80dp, h: 80dp)
            if show { col(h: .fit) { scroll_view(w: 80dp, h: 80dp) } }
            scroll_view(w: 80dp, h: 80dp, overscroll: .propagate)
            scroll_view(w: 80dp, h: 80dp, skin: Inherited)
            scroll_view(w: 80dp, h: 80dp, skin: Exhaustive(pass: show))
            scroll_view(w: 80dp, h: 80dp, skin: Partial(pass: show))
            Separate()
        }
        scroll_view(w: 80dp, h: 80dp)
    }
}
"#,
        "nested_scroll_missing_overscroll",
        3,
    );
}

#[test]
fn rtl_mirrored_rotated_icon_checks_inline_and_attached_rotations() {
    expect_warnings(
        r#"
skin Rotated { rotate: -45deg }
skin Paired { ...Rotated; when .rtl { rotate: 45deg } }
skin RtlOnly { when .rtl { rotate: 0deg } }
skin Unpaired { when .hover || .rtl { rotate: 90deg } }
skin Mirrored { mirror_rtl: true; rotate: 0.25turn }
skin HighContrastOnlyRtl {
    rotate: 90deg
    when .rtl && .high_contrast { rotate: -90deg }
}
export component App(angle: Angle = 45deg, show: Bool = false) {
    row {
        icon(mirror_rtl: true, rotate: 90deg)
        icon(mirror_rtl: true) { when .hover { rotate: -90deg } }
        icon(mirror_rtl: true, skin: Rotated)
        icon(mirror_rtl: true, skin: Unpaired)
        icon(skin: Mirrored)
        icon(mirror_rtl: false, skin: Mirrored)
        icon(mirror_rtl: true, rotate: 1rad)
        icon(mirror_rtl: true, rotate: 0deg)
        icon(mirror_rtl: true, rotate: 180deg)
        icon(mirror_rtl: true, rotate: -180deg)
        icon(mirror_rtl: true, rotate: -0.5turn)
        icon(mirror_rtl: true, rotate: angle)
        icon(mirror_rtl: false, rotate: 90deg)
        icon(mirror_rtl: true, skin: Paired)
        icon(mirror_rtl: true, rotate: 90deg, skin: RtlOnly)
        icon(mirror_rtl: true, skin: Rotated) { when .rtl { transform: { rotate: 45deg } } }
        icon(mirror_rtl: true, skin: Rotated, rotate: 0deg)
        icon(mirror_rtl: true, rotate: 45deg) {
            when .rtl && show { rotate: -45deg }
        }
        icon(mirror_rtl: true, skin: HighContrastOnlyRtl)
        icon(mirror_rtl: true, rotate: 45deg) {
            when .rtl && show { rotate: -45deg }
            when .rtl && !show { rotate: -30deg }
        }
    }
}
"#,
        "rtl_mirrored_rotated_icon",
        8,
    );
}

#[test]
fn formatted_row_keys_can_alias_retained_state_even_in_singleton_loops() {
    expect_warnings(
        r#"
struct Item { id: RowKey }
component Draft() {
    state draft: String = ""
    text(draft)
}
component Wrapper() { row { Draft() } }
export component App(owner: RowKey, label: String, rows: List<Item>, ids: List<RowKey>) {
    state current: RowKey = owner
    let alias = current
    col {
        for tag in [label] key f"{alias}:{tag}" { Draft() }
        for identity in [owner] key f"{identity}:{label}" { Wrapper() }
        for item in rows key f"row:{item.id}" { text_input() }
        for id in ids key f"{id}" { Draft() }
        for value in [label] key f"{owner}:{value}" { text_area() }
    }
}
"#,
        "duplicate_or_shadowed_key",
        5,
    );
    expect_warnings(
        r#"
component Editor() { text_input() }
export component App(owner: RowKey, label: String, row_key: String) {
    col {
        for identity in [owner] key identity {
            for accepted in [label] key accepted { Editor() }
        }
        for identity in [owner] key f"{identity}:{label}" { text(label) }
        for identity in [row_key] key f"row:{identity}" { Editor() }
    }
}
"#,
        "duplicate_or_shadowed_key",
        0,
    );
}

#[test]
fn formatted_row_keys_follow_local_and_imported_aliases() {
    for (types, element, binder, key) in [
        (
            "type ItemId = RowKey\nstruct Item { id: ItemId }",
            "Item",
            "item",
            "item.id",
        ),
        (
            r#"import { EntityKey } from "./keys.fret""#,
            "EntityKey",
            "id",
            "id",
        ),
        (
            r#"import { EntityKey } from "./keys.fret"
struct Row { id: EntityKey }
type Entry = Row"#,
            "Entry",
            "row",
            "row.id",
        ),
        (
            r#"import { EntityKey as RowKey } from "./keys.fret""#,
            "RowKey",
            "id",
            "id",
        ),
    ] {
        expect_warnings(
            &format!(
                r#"{types}
export component App(rows: List<{element}>) {{
    col {{ for {binder} in rows key f"{{{key}}}" {{ text_input() }} }}
}}"#
            ),
            "duplicate_or_shadowed_key",
            1,
        );
    }
}

#[test]
fn formatted_keys_ignore_shadowed_row_key_and_string_aliases() {
    expect_warnings(
        r#"
struct RowKey { label: String }
type Label = String
export component App(rows: List<RowKey>, labels: List<Label>) {
    col {
        for row in rows key f"{row.label}" { text_input() }
        for label in labels key f"{label}" { text_input() }
    }
}
"#,
        "duplicate_or_shadowed_key",
        0,
    );
}

#[test]
fn duplicate_or_shadowed_key_tracks_ancestors_and_feasible_siblings() {
    expect_warnings(
        r##"
enum Mode { A, B }
component Forward(...root: Props<Layout>) { row(...root) }
export component App(show: Bool, mode: Mode, dynamic: String) {
    col(key: "ancestor") {
        row { if show { Forward(key: "ancestor") } }
        row(key: "direct")
        row(key: "direct")
        if show { row(key: "branch") } else { row(key: "branch") }
        row(key: "branch")
        if show { row(key: "complementary") }
        if !show { row(key: "complementary") }
        if false { row(key: "never") }
        row(key: "never")
        if mode == .A { row(key: "discrete") }
        if mode == .B { row(key: "discrete") }
        match show {
            true => { row(key: "arm") }
            false => { row(key: "arm") }
        }
        row { frame(key: "different_parent") }
        row { frame(key: "different_parent") }
        for item in ["a", "b"] key item { row(key: item) }
        for i in [1, 2] key "same" { text(f"{i}") }
        frame(key: "outside")
        for i in ["a", "b"] key i { frame(key: "outside") }
        frame(key: r#"rawkey"#)
        frame(key: "rawkey")
        row(key: dynamic)
        row(key: dynamic)
        row(item_key: "item")
        row(item_key: "item")
    }
}
"##,
        "duplicate_or_shadowed_key",
        6,
    );
}
