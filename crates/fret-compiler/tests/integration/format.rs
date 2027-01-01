use fret_compiler::{
    CompileOptions, FormatError, FormatOptions, MemoryPackageFs, TextEdit, WorkspaceManifest,
    compile_package, format_edits, format_edits_with_options, format_source,
    format_source_with_options,
};
use fret_syntax::{
    BuiltinDirective, DiagnosticCode, GreenElement, GreenNode, ParseLimits, SyntaxKind as K, parse,
};

#[test]
fn expanded_style_records_and_conditions_retain_their_breaks() {
    let source = "@fret(1)\nskin Card {\n    border: {\n        width: 1px,\n        color: #fff,\n    }\n    when .hover {\n        bg: #fff\n    }\n}\n";
    assert_eq!(format_source(source).unwrap(), source);
    let compact = "@fret(1)\nskin Card {\n    border: { width: 1px, color: #fff }\n    when .hover { bg: #fff }\n}\n";
    assert_eq!(format_source(compact).unwrap(), compact);
}

#[test]
fn canonical_spacing_and_layout() {
    let source = "\u{feff} \t@fret(1)\r\nimport{A,b as c}from\"./a.fret\"\r\nconst n:Int=1+2\r\ncomponent Demo(inout  value : Number){\r\n    text(f\"λ { value +  1.0 :.2}\",w:24dp)\r\n}\r\n\r\n";
    let expected = "\u{feff}@fret(1)\nimport { A, b as c } from \"./a.fret\"\n\nconst n: Int = 1 + 2\n\ncomponent Demo(inout value: Number) {\n    text(f\"λ {value + 1.0:.2}\", w: 24dp)\n}\n";
    assert_eq!(format_source(source).unwrap(), expected);
    assert_eq!(format_source(expected).unwrap(), expected);
    assert!(format_edits(expected).unwrap().is_empty());
}

#[test]
fn reports_syntax_and_option_errors() {
    assert_eq!(
        format_source("@fret(1)\nconst x: Int = 1\r"),
        Err(FormatError::InvalidSyntax(
            DiagnosticCode::BareCarriageReturn
        ))
    );
    let options = FormatOptions::default().with_indent_width(33);
    assert_eq!(
        format_source_with_options("@fret(1)\n", options),
        Err(FormatError::IndentLimit)
    );
}

use crate::frozen_spec::SPEC;

fn exemplars() -> impl Iterator<Item = &'static str> {
    let section = SPEC
        .split_once("\n## 6. ")
        .unwrap()
        .1
        .split_once("\n## 7. ")
        .unwrap()
        .0;
    section.split("\n```fret\n").skip(1).map(|code| {
        let end = code.find("\n```").unwrap();
        &code[..=end]
    })
}

fn comments(text: &str) -> Vec<&str> {
    let lexed = fret_syntax::lexer::lex(text, ParseLimits::default());
    lexed
        .tokens
        .into_iter()
        .filter(|token| {
            matches!(
                token.kind(),
                K::LineComment | K::DocComment | K::BlockComment
            )
        })
        .map(|token| &text[token.range().start as usize..token.range().end as usize])
        .collect()
}

#[track_caller]
fn apply(source: &str, edits: &[TextEdit]) -> String {
    let mut cursor = 0;
    let mut result = String::new();
    for edit in edits {
        let (start, end) = (edit.start() as usize, edit.end() as usize);
        assert!(cursor <= start && start <= end && end <= source.len());
        for offset in [start, end] {
            assert!(source.is_char_boundary(offset));
            assert!(!(offset > 0 && source.as_bytes().get(offset - 1..=offset) == Some(b"\r\n")));
        }
        assert_ne!(&source[start..end], edit.replacement());
        result.push_str(&source[cursor..start]);
        result.push_str(edit.replacement());
        cursor = end;
    }
    result.push_str(&source[cursor..]);
    result
}

#[track_caller]
fn verified(source: &str, options: FormatOptions) -> String {
    let parsed = parse(source);
    assert!(parsed.is_ok(), "{:#?}", parsed.diagnostics());
    let formatted = format_source_with_options(source, options)
        .unwrap_or_else(|error| panic!("{options:?}: {error}\n{source}"));
    assert!(parse(&formatted).is_ok());
    assert_eq!(
        format_source_with_options(&formatted, options).unwrap(),
        formatted
    );
    assert_eq!(comments(&formatted), comments(source));
    let edits = format_edits_with_options(source, options).unwrap();
    assert_eq!(apply(source, &edits), formatted);
    assert!(
        format_edits_with_options(&formatted, options)
            .unwrap()
            .is_empty()
    );
    formatted
}

#[test]
fn composition_sugar_formats_idempotently() {
    let source = r#"@fret(1)
bus Table @deprecated(note:"Old"){extern count:Int}
component Demo(){Child(){
export on edit
export on changed=edit
export part trigger
export slot error
export slot title=heading
export part{trigger @deprecated(note:"Old"), label=caption :Skin<Paint>,}
export on{edit @deprecated(note:"Old"), outer_filter=filter,}
fill body(value:v)=>slot editor(value:v)
fill guarded(x) when show=>slot outer(value:x){frame}
fill loading=>slot
fill footer=>slot bottom{text("fallback")}
fill=>slot
}}
"#;
    let formatted = verified(source, FormatOptions::default());
    assert!(
        formatted.contains("label = caption: Skin<Paint>"),
        "{formatted}"
    );
    assert!(formatted.contains("outer_filter = filter"), "{formatted}");
    for clause in [
        "export on edit",
        "export on changed = edit",
        "export part trigger",
        "export slot error",
        "export slot title = heading",
        "fill body(value: v) => slot editor(value: v)",
        "fill guarded(x) when show => slot outer(value: x)",
    ] {
        assert!(formatted.contains(clause), "{formatted}");
    }
    assert!(formatted.contains("fill loading => slot"), "{formatted}");
    assert!(
        formatted.contains("fill footer => slot bottom {"),
        "{formatted}"
    );
    assert!(formatted.contains("fill => slot"), "{formatted}");
}

#[test]
fn frozen_exemplars_format_and_compile() {
    for formatted in [false, true] {
        let sources: Vec<_> = exemplars()
            .map(|source| {
                if formatted {
                    verified(source, FormatOptions::default())
                } else {
                    source.to_owned()
                }
            })
            .collect();
        compile_exemplars(&sources);
    }
}

fn compile_exemplars(sources: &[String]) {
    let [studio, inventory, patch, hud] = sources else {
        panic!("expected four §6 modules")
    };
    assert!(studio.contains("component StudioWorkbench"));
    assert!(inventory.contains("component InventoryTransfer"));
    assert!(inventory.contains("component LobbyCodeInput"));
    assert!(hud.contains("component PhantomHud"));

    let mut fs = MemoryPackageFs::new();
    insert_studio(&mut fs, studio);
    assert_compiles(&fs, "studio", None);

    let game_dep = "[dependencies]\n\"@fret_ui/game\" = { path = \"../game\" }\n";
    insert_game(&mut fs);
    insert_app(
        &mut fs,
        "workshop/inventory",
        "@phantom_rpg/hud",
        inventory,
        game_dep,
    );
    fs.insert_text(
        "workshop/patch/fret.toml",
        r#"
[package]
name = "inventory_patch"
version = "1.0.0"
role = "mod"
entry = "src/main.fret"

[mod]
target = "@phantom_rpg/hud"
target_version = ">=1.0, <2.0"
"#,
    );
    fs.insert_text("workshop/patch/src/main.fret", patch);
    let workspace = {
        let mut workspace = WorkspaceManifest::default();
        workspace.members = ["inventory", "patch", "game", "phantom"]
            .map(str::to_owned)
            .into();
        workspace
    };
    assert_compiles(&fs, "workshop/inventory", Some(&workspace));
    assert_compiles(&fs, "workshop/patch", Some(&workspace));

    insert_app(
        &mut fs,
        "workshop/phantom",
        "phantom_hud",
        hud,
        &format!(
            r#"
{game_dep}
[assets]
include = ["phantom/cutin.wav", "assets/threat_arc.png"]

[i18n]
canonical = "locales/en-US.ftl"
"#
        ),
    );
    fs.insert_text(
        "workshop/phantom/locales/en-US.ftl",
        "hud.hold = Hold { $key } to charge { $ability }.\n",
    );
    fs.insert_bytes("workshop/phantom/phantom/cutin.wav", b"RIFF\x26\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data\x02\0\0\0\0\0".to_vec());
    assert_compiles(&fs, "workshop/phantom", Some(&workspace));
}

fn assert_compiles(fs: &MemoryPackageFs, path: &str, workspace: Option<&WorkspaceManifest>) {
    let output = compile_package(fs, path, workspace, &CompileOptions::default());
    assert!(
        output.diagnostics.is_empty(),
        "{path}: {:#?}",
        output.diagnostics
    );
    assert!(output.fretb.is_some(), "{path} did not emit a bundle");
}

fn insert_app(fs: &mut MemoryPackageFs, root: &str, name: &str, source: &str, tables: &str) {
    fs.insert_text(
        format!("{root}/fret.toml"),
        format!(
            r#"
[package]
name = "{name}"
version = "1.0.0"
role = "app"
entry = "src/main.fret"

[exports]
"." = "src/main.fret"
{tables}
"#
        ),
    );
    fs.insert_text(format!("{root}/src/main.fret"), source);
}

fn font(family: &str) -> String {
    format!(
        "\n[fonts.families]\n\"{family}\" = {{ files = [\"fixture.ttf\"], fallback = [\"system-ui\"] }}\n"
    )
}

const TEST_FONT: &[u8] =
    include_bytes!("../../../../kits/fret-test/tests/fixtures/FiraMono-subset.ttf");

fn insert_studio(fs: &mut MemoryPackageFs, source: &str) {
    insert_app(
        fs,
        "studio",
        "studio_workbench",
        source,
        &format!(
            "{}\"JetBrains Mono\" = {{ files = [\"fixture.ttf\"], fallback = [\"system-ui\"] }}\n",
            font("Inter")
        ),
    );
    fs.insert_bytes("studio/fixture.ttf", TEST_FONT.to_vec());
    fs.insert_text(
        "studio/src/studio_types.fret",
        r#"@fret(1)
export type RowKey = u64
export type OutlinerAdapter<T> = VirtualAdapter<T>
struct Material { name: String }
export struct SceneNode {
    id: RowKey
    name: String
    depth: Int
    has_error: Bool
    material: Material
    children: List<SceneNode>
}
export struct InspectorModel { material_name: String; roughness: Number; coat_weight: Number }
"#,
    );
    fs.insert_text(
        "studio/src/controls/mod.fret",
        r#"@fret(1)
export component Accordion(title: String, open: Bool) {
    col {
        text(title)
        if open { slot }
    }
}
export component ScrubNumber(inout value: Number, ...root: Props<Layout>) {
    frame(...root) { text(f"{value}") }
}
export component SplitPanel(inout ratio: Ratio, ...root: Props<Layout>) {
    row(...root) {
        col(w: fr(ratio), h: 1fr) { slot first }
        col(w: 1fr, h: 1fr) { slot second }
    }
}
export component TextInput(inout value: String, ...root: Props<Layout>) {
    text(value, ...root)
}
"#,
    );
}

fn insert_game(fs: &mut MemoryPackageFs) {
    fs.insert_bytes(
        "workshop/phantom/assets/threat_arc.png",
        super::exemplars::PNG.to_vec(),
    );
    fs.insert_text("workshop/game/fret.toml", super::exemplars::GAME_MANIFEST);
    fs.insert_text(
        "workshop/game/src/index.fret",
        super::exemplars::GAME_TOKENS,
    );
}

const MESSY: &str = r####"@fret(1)
@ story ( "gallery" )
import { Panel , Widget as Control } from "./controls.fret"
export { Other as Public } from "./other.fret"
export(package) extern readonly current : Boxed < String ? > = "gallery.token"
/// Account state for the gallery.
enum Phase <T>{ Cold, Hot( T ), Pending(reason:String, retry : Int),Ready, }
struct Card<T>{body:T; visible:Bool=true, accent:Color=#aBcDeF80 }
type Optional<T> = (T ?)?
const panel : Color = #112233
context density: Length=  1_0dp
fn scale<T>(value:T, amount:Number,offset: Number)->T{let (x,y)=(1,2); value}
const count:Int=10  %3
const quotient:Number=12.0/ 2- -1.0
const raw:String=r#"// no comment { } é  "#
const pair: Int= coordinates . 0 . 10
const numeric_projection: Int=1 . 0
const label:String=f"HP {{ ♥ }} { health /  capacity :.2} / {ready ? "now" : f"{phase_value}"} / { {hp:capacity}.hp:.1}"
action save(label: String, data: String?) = "gallery.save"
keymap Shortcuts{ @shortcut( "Alt+S",save,allow_in_text_input : true ) }
tokens Scheme as colors{ layers{ rest:Color=#112233; hover:Color=#445566 } }
theme light for Scheme{layers{rest=#aabbcc}}
keyframes fade{from{opacity:0} 50% {opacity:0.5} to{opacity:1.0}}
skin Base{pad:8dp}
// The original comment includes unicode and nested markers.
skin VeryLongGallerySkin(disabled:Bool=false,attention:Bool=false,quiet:Bool=true, highlight:Bool=false){
... Base
@transition(prop:.opacity,duration:120ms)
@animation(frames:fade,duration:120ms,track:"visibility",phase:.enter)
@material(glass,params:{radius:12dp, color:#ff00aa})
when ! disabled && attention || highlight{border:{width:1px,color:$colors . layers . hover}}
part badge { when .pressed { bg:#123456 ; color : #ffffffff } }
}
@ mod override Gallery { part badge{when .hover{bg:#778899}} }
export component Gallery<T>(inout value : T, inout secondary : T?=null,... root: Props<Layout,Paint,A11y>)
 wraps headless :: Gallery
 @deprecated( note: "Prefer the new gallery", since: "1.0.0", replace_with: "NextGallery" )
 @max_depth( 3, remaining as steps )
{
state phase:Phase<Int>= .Cold
computed label: String= match phase{.Cold=>"Cold",.Hot(index)=>f"Item {index}", _=>"Other"}
event changed(new_value:T,old_value:T)
out desired: T?=secondary
choreography presence(phase){
from .Cold|.Ready->.Hot{
handoff:.overlap(30ms)
cue("tone",haptic:.heavy) at 15ms
&popup{play fade
 duration:80ms phase:.enter at 1ms}
}
from .Hot->*{ &popup{transition .opacity duration:120ms curve:.linear phase:.exit}}
}
col &root(... root,w:1fr,h:1fr,skin:[VeryLongGallerySkin(disabled:phase==.Cold),phase!=.Ready ? Base : null])
 @theme( apply : [ Scheme,phase==.Cold?light:null] )
 @portal_host(space:.local,clip:.panel,modal:.local)
 @input_seat(.hud) @container(axis:.inline) @scroll_scope() @focus(remember:true,up:.auto)
 as export part canvas:Skin<Layout,Paint> {
    provide density:6dp
    consume density as inset:Length=2dp
    when container.w<480dp{ pad:inset; gap:2dp }
    on press(label: value,...) => {
      let level=1 +
        2 * ( 3 - 4 )
      if let input=secondary {
        set value=input
      }else{match phase{.Cold=>emit save(label:"cold",data:current)
        _=>emit write_intent(secondary??value,value)}}
    }
    fill first(row:local) when phase==.Hot => slot detail(row:local) { text(local) }
    command_context { mask forward; help: true }
    slot detail(handle:&root, part:canvas, anchor:true){text("empty")}
    scroll_view(@scroll_scope, w:100dp) {
        for card,_idx in @ virtual ( card_adapter, extent:24dp, capacity:64, overscan:8 , when:phase==.Hot ) {
            for other in card.children key other.id @ bounded(max:4){
                let selected=other?.payload ?. [ 0 ] ?? alternate
                let rebuilt={... selected,opacity:0.4,width:12dp,label:"long sample text"}
                let items=[... others,selected,other,pick:: < Boxed < T ? > > ( current ) ]
                match selected{
                    .Missing=>{text("missing")}
                    .Ready(message)=>{text(message)}
                    _=>{text("unknown")}
                }
            }
        }
    }
    Panel &bound(value<=>value using .blur|.enter,next<=>?secondary??fallback) as export part badge:Skin<Paint> {}
    row @state_scope(panel) @item_group { frame @wire(headless::Button::Trigger) }
    icon &popup( #123456 , size:36dp ) @portal(to:&root) @anchor_to(&root,collision:.flip_shift,offscreen:.clamp_rect,gap:4dp,cross_offset:-2dp,margin:3dp,size:[.match_anchor_width,.fit_main],fallback:.best_fit,limit_shift:true,hide_when_clipped:.report)
    frame @attach_to(&root,route:.hover) @visual_from(&root,.hover,.pressed) @flip(key:"selection",duration:160ms,curve:.ease_out,mode:.redraw)
}
}
"####;

fn skip_optional_commas<'a>(root: &GreenNode, source: &'a str) -> Vec<(K, &'a str)> {
    fn tokens<'a>(
        node: &GreenNode,
        source: &'a str,
        offset: &mut usize,
        out: &mut Vec<(K, &'a str)>,
    ) {
        for child in node.children() {
            match child {
                GreenElement::Node(child) => tokens(child, source, offset, out),
                GreenElement::Token(token) => {
                    let end = *offset + token.width() as usize;
                    if !token.kind().is_trivia() {
                        out.push((token.kind(), &source[*offset..end]));
                    }
                    *offset = end;
                }
            }
        }
    }
    let mut entries = Vec::new();
    tokens(root, source, &mut 0, &mut entries);
    entries
        .windows(2)
        .filter_map(|pair| {
            (pair[0].0 != K::Comma
                || !matches!(pair[1].0, K::RParen | K::RBrace | K::RBracket | K::Gt))
            .then_some(pair[0])
        })
        .collect()
}

#[test]
fn all_directives_and_v1_syntax_are_stable_at_each_width() {
    let parsed = parse(MESSY);
    let root = parsed.root();
    let expected_nodes: Vec<_> = root.descendants().map(|node| node.kind()).collect();
    let expected_tokens = skip_optional_commas(root.green(), MESSY);
    for line_width in [60, 80, 100, 120] {
        let formatted = verified(MESSY, FormatOptions::new(line_width, 4));
        let reparsed = parse(&formatted).root();
        assert!(
            reparsed
                .descendants()
                .map(|node| node.kind())
                .eq(expected_nodes.iter().copied())
        );
        assert_eq!(
            skip_optional_commas(reparsed.green(), &formatted),
            expected_tokens
        );
        for directive in BuiltinDirective::ALL {
            let needle = match directive {
                BuiltinDirective::ItemGroup => format!("@{}", directive.name()),
                _ => format!("@{}(", directive.name()),
            };
            assert!(formatted.contains(&needle), "{directive:?}");
        }
        for fragment in [
            "Boxed<String?>",
            "export(package)",
            "headless::Gallery",
            "...root: Props<",
            "?? fallback",
            "using .blur | .enter",
            "?.[0]",
            "coordinates.0.10",
            "1 .0",
            "{{ ♥ }}",
            ":.2}",
            "r#\"// no comment { } é  \"#",
            "#aBcDeF80",
            "count: Int = 10 % 3",
            "12.0 / 2 - -1.0",
            "@mod override Gallery",
            "@scroll_scope,",
        ] {
            assert!(
                formatted.contains(fragment),
                "missing {fragment:?} at width {line_width}:\n{formatted}"
            );
        }
    }
}

#[test]
fn wraps_only_inside_the_cst_delimiters_that_allow_it() {
    let source = r#"@fret(1)
fn compute(alpha: Int, beta: Int, gamma: Int) -> Int = alpha + beta + gamma
component Screen(inout value: Int) {
col(w: 36dp, pad: 4dp, color: #abcdef) @theme(apply: choose ? light : Dark) {
let items: List<Int> = [11111, 22222, 33333, 44444]
let fields: Data = { alpha: 111, beta: 222, gamma: 333 }
let n = items
row
text(n[0], w: 42dp, h: 16dp)
}
}
"#;
    let formatted = verified(source, FormatOptions::new(36, 2));
    assert!(
        formatted.contains("fn compute(\n  alpha: Int,\n  beta: Int,\n  gamma: Int,\n) -> Int"),
        "{formatted}"
    );
    assert!(
        formatted.contains("col(\n    w: 36dp,\n    pad: 4dp,\n    color: #abcdef,\n  )"),
        "{formatted}"
    );
    assert!(formatted.contains("let items: List<Int> = [\n      11111,\n      22222,\n      33333,\n      44444,\n    ]"), "{formatted}");
    assert!(
        formatted.contains(
            "let fields: Data = {\n      alpha: 111,\n      beta: 222,\n      gamma: 333,\n    }"
        ),
        "{formatted}"
    );
    assert!(
        formatted.contains("let n = items\n    row\n    text("),
        "{formatted}"
    );
}

#[test]
fn measures_the_import_path_and_wraps_single_expression_groups_without_commas() {
    let source = "@fret(1)\nimport { A, B } from \"./x.fret\"\nexport { A, B } from \"./x.fret\"\nconst a: Int = (10 /* 中文 */ + 20)\nstruct S { x: Int, }\n";
    let options = FormatOptions::default().with_line_width(22);
    let formatted = verified(source, options);
    assert_eq!(
        formatted,
        "@fret(1)\nimport {\n    A,\n    B,\n} from \"./x.fret\"\n\nexport {\n    A,\n    B,\n} from \"./x.fret\"\n\nconst a: Int = (\n    10 /* 中文 */ + 20\n)\n\nstruct S {\n    x: Int,\n}\n"
    );
    assert!(
        formatted
            .lines()
            .all(|line| line.chars().count() <= options.line_width)
    );
}

#[test]
fn wraps_motion_track_fields_at_continuation_boundaries() {
    let source = "@fret(1)\ncomponent C() {\nchoreography intro(true) {\nfrom false -> true {\n&intro {\nplay entrance\nduration: 160ms\ncurve: .ease_out\nphase: .enter\nreduced_motion: .reduce\nat 40ms\n}\n}\n}\n}\n";
    let formatted = verified(source, FormatOptions::default());
    assert!(
        formatted.contains(concat!(
            "                play entrance\n",
            "                    duration: 160ms\n",
            "                    curve: .ease_out\n",
            "                    phase: .enter\n",
            "                    reduced_motion: .reduce\n",
            "                    at 40ms\n",
        )),
        "{formatted}"
    );
}

#[test]
fn keeps_literal_and_comment_bytes_and_local_edits() {
    let source = concat!(
        "\u{feff}/* preamble */\r\n  @fret(1) /// trailing header comment\r\n",
        "/// déclaration 🜁\r\nconst  title : String = r#\"one\r\ntwo\"# /* α /* β */\r\nγ */\r\n",
        "const label: String = \"\u{1f30d}\"        // keep these spaces   \r\n\r\n",
    );
    let formatted = verified(source, FormatOptions::default());
    assert!(formatted.starts_with("\u{feff}@fret(1)\n/* preamble */\n/// trailing header comment\n\n/// déclaration 🜁\nconst title: String"), "{formatted}");
    assert!(formatted.contains("r#\"one\r\ntwo\"# /* α /* β */\r\nγ */"));
    assert!(formatted.ends_with("\"🌍\" // keep these spaces   \n"));
    let root = parse(&formatted).root();
    let decl = root
        .children()
        .find(|node| node.kind() == K::ConstDecl)
        .unwrap();
    assert_eq!(
        decl.leading_doc_comments()
            .iter()
            .map(fret_syntax::SyntaxToken::text)
            .collect::<Vec<_>>(),
        ["/// déclaration 🜁"]
    );

    let source = "@fret(1)\nconst label: String = \"🌍\"  // café\n";
    let extra_space = source.find("  //").unwrap() as u32 + 1;
    assert_eq!(
        format_edits(source).unwrap(),
        [TextEdit::new(extra_space, extra_space + 1, String::new())]
    );
}

#[test]
fn keeps_preamble_docs_detached_from_the_first_declaration() {
    let source =
        "/// This describes the module.\n@fret(1)\n/// This describes the value.\nconst n:Int=1\n";
    let formatted = verified(source, FormatOptions::default());
    assert_eq!(
        formatted,
        "@fret(1)\n/// This describes the module.\n\n/// This describes the value.\nconst n: Int = 1\n"
    );
    let declaration = parse(&formatted)
        .root()
        .children()
        .find(|node| node.kind() == K::ConstDecl)
        .unwrap();
    let docs = declaration.leading_doc_comments();
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0].text(), "/// This describes the value.");
}

#[test]
fn preserves_leading_story_pragma_before_fret_header() {
    let story = concat!(
        "// fret-story {\"schema\": 1, \"id\": \"app.sample\", \"title\": \"Sample\", \"symbols\": [\"Button\"], \"viewport\": [640, 480]}\n",
        "@fret(1)\n",
        "@story(\"app.sample\")\n\n",
        "export component Story() {\n    col(w: 100%)\n}\n",
    );
    let formatted = verified(story, FormatOptions::default());
    assert_eq!(formatted, story);

    let with_preamble = concat!(
        "\u{feff}// fret-story {\"schema\": 1, \"id\": \"app.sample\", \"title\": \"Sample\", \"symbols\": [\"Button\"], \"viewport\": [640, 480]}\n",
        "/* preamble */\n",
        "@fret(1)\n",
        "const n:Int=1\n",
    );
    let formatted = verified(with_preamble, FormatOptions::default());
    assert_eq!(
        formatted,
        concat!(
            "\u{feff}// fret-story {\"schema\": 1, \"id\": \"app.sample\", \"title\": \"Sample\", \"symbols\": [\"Button\"], \"viewport\": [640, 480]}\n",
            "@fret(1)\n",
            "/* preamble */\n\n",
            "const n: Int = 1\n",
        )
    );
}

#[test]
fn keeps_postfix_and_infix_tokens_on_their_side_of_hard_newlines() {
    let source = r#"@fret(1)
fn tuple()->(Int,Int){let x=other
(1,2)}
fn index()->Int{let x=other
[1,2][0]??0}
fn dot()->Mode{let x=other
.Default}
fn prefix()->Int{let x=other
-2}
"#;
    let formatted = verified(source, FormatOptions::default());
    for tail in ["(1, 2)", "[1, 2][0] ?? 0", ".Default", "-2"] {
        assert!(formatted.contains(&format!("let x = other\n    {tail}\n}}")));
    }
}

#[test]
fn layout_growth_respects_the_output_budget() {
    let source = format!(
        "@fret(1)\ncomponent Screen() {{\n{}{}{}",
        "row {\n".repeat(52),
        "row\n".repeat(5_100),
        "}\n".repeat(53),
    );
    assert!(parse(&source).is_ok());
    let options = FormatOptions::default().with_indent_width(32);
    assert_eq!(
        format_source_with_options(&source, options),
        Err(FormatError::OutputLimit)
    );
    assert_eq!(
        format_edits_with_options(&source, options),
        Err(FormatError::OutputLimit)
    );
}

#[test]
fn unknown_revisions_pass_through_and_invalid_modules_fail_closed() {
    for unknown in [
        "\u{feff}  @fret(27)\r\nfuture[100sec] // ω\r\n\r\n",
        "@fret(27)\nfuture[",
    ] {
        assert_eq!(format_source(unknown).unwrap(), unknown);
        assert!(format_edits(unknown).unwrap().is_empty());
    }
    for (source, code) in [
        ("const a: Int = 1", DiagnosticCode::MissingHeader),
        ("@fret(01)\n", DiagnosticCode::InvalidHeader),
        (
            "@fret(1)\nconst x: Length = 10dps\n",
            DiagnosticCode::InvalidNumberSuffix,
        ),
        ("@fret(1)\n/* open", DiagnosticCode::UnterminatedComment),
        (
            "@fret(1)\nconst x: String = r#\"bad\rline\"#\n",
            DiagnosticCode::BareCarriageReturn,
        ),
        ("@fret(27)\rfuture()", DiagnosticCode::InvalidHeader),
        (
            "@fret(1)\nconst x: Int = 1\n+ 2\n",
            DiagnosticCode::UnexpectedToken,
        ),
    ] {
        assert_eq!(
            format_source(source),
            Err(FormatError::InvalidSyntax(code)),
            "{source:?}"
        );
        assert_eq!(
            format_edits(source),
            Err(FormatError::InvalidSyntax(code)),
            "{source:?}"
        );
    }
    let oversized = " ".repeat(ParseLimits::default().max_bytes as usize + 1);
    assert_eq!(format_source(&oversized), Err(FormatError::OutputLimit));
}

#[test]
fn hard_line_continuations_and_match_arms_are_idempotent() {
    let source = r#"@fret(1)
skin S(a: Bool) { match a { true => { bg: #fff }, false => { bg: #000 } } }
component C() {
    let n = data
        ?.item
        ?.count
        ?? 0
    let b = n
        != 1
        && n
        == 2
        || false
    let mixed = match b { true
        | false
        => 1
        , _ => 0 }
    let signed = match n { 1 => 3
        - 2
        -2 => 2, _ => 0 }
    let s = match k {
        .A => b
            ? "yes"
            : "no"
        .B => "other",
    }
    match b { true => { text(s) }, false => { frame() } }
}"#;
    let formatted = format_source(source).unwrap();
    assert_eq!(format_source(&formatted).unwrap(), formatted);
}
