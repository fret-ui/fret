#![forbid(unsafe_code)]
use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_compiler::{MemoryPackageFs, catalog::ControlCatalog, compile_package_with_catalog};
use fret_core::{NodeId, UiTree};
use fret_data::{
    DataStore, UiValue,
    runtime::{
        BundleMountOptions, ControllerProtocol, FretBundle, ProtocolRole, WireEdgeKind as Edge,
    },
};

fn graph(
    tree: &mut UiTree,
    _: &mut DataStore,
    _: NodeId,
    node: NodeId,
    role: &str,
    edge: Option<Edge>,
    value: &UiValue,
) {
    if matches!(edge, Some(Edge::PairedRole)) && role == "Canvas" && value == &true.into() {
        tree.set_text_authoritative(node, "drawn").unwrap();
    }
}
fn transport(
    tree: &mut UiTree,
    _: &mut DataStore,
    _: NodeId,
    node: NodeId,
    role: &str,
    edge: Option<Edge>,
    value: &UiValue,
) {
    if matches!(edge, Some(Edge::RouteForward)) && role == "Meter" && value == &true.into() {
        tree.set_text_authoritative(node, "playing").unwrap();
    }
}
fn protocols() -> [ControllerProtocol; 2] {
    [
        ControllerProtocol::new(
            "studio_ctl",
            "BezierGraph",
            vec![
                ProtocolRole::new("Tool", 1, Some(1), &["frame"])
                    .with_edge(Edge::PairedRole, "Canvas"),
                ProtocolRole::new("Canvas", 1, Some(1), &["text"]),
            ],
        )
        .with_port("active", "Bool", false, true),
        ControllerProtocol::new(
            "audio_ctl",
            "Transport",
            vec![
                ProtocolRole::new("Play", 1, Some(1), &["frame"])
                    .with_edge(Edge::DelegatedTrigger, "Play")
                    .with_edge(Edge::RouteForward, "Meter")
                    .with_edge(Edge::KitMultiRole, "Meter"),
                ProtocolRole::new("Meter", 1, Some(3), &["text", "frame"]),
            ],
        ),
    ]
}
fn compile(source: &str) -> fret_compiler::CompileOutput {
    compile_with(source, protocols())
}
fn compile_with(
    source: &str,
    contracts: impl IntoIterator<Item = ControllerProtocol>,
) -> fret_compiler::CompileOutput {
    let mut catalog = ControlCatalog::default();
    for p in contracts {
        catalog.register_protocol(p).unwrap();
    }
    let mut fs = MemoryPackageFs::new();
    fs.insert_text(
        "fret.toml",
        "[package]
name='app'
version='1.0.0'
role='app'
entry='main.fret'
",
    );
    fs.insert_text("main.fret", source);
    compile_package_with_catalog(&fs, "", None, &Default::default(), &catalog)
}
const SOURCE: &str = r#"@fret(1)
component Graph(inout active: Bool = state(false)) wraps studio_ctl::BezierGraph {
    col {
        frame @wire(studio_ctl::BezierGraph::Tool)
        slot canvas(wire: studio_ctl::BezierGraph::Canvas) { text("empty") }
    }
}
component Player() wraps audio_ctl::Transport {
    row {
        frame @wire(audio_ctl::Transport::Play)
        text("left") @wire(audio_ctl::Transport::Meter)
        text("right") @wire(audio_ctl::Transport::Meter)
    }
}
export component Main() { col { Graph() { fill canvas { text("custom") } }; Player() } }
"#;
#[test]
fn nominal_protocols_route_live_inputs_across_reload() {
    assert_eq!(CONTROL_TAGS.len(), 50);
    let image = |source: &str| {
        let out = compile(source);
        assert!(out.fretb.is_some(), "{:#?}", out.diagnostics);
        FretBundle::from_fretb(&out.fretb.unwrap(), &Default::default()).unwrap()
    };
    let bundle = image(SOURCE);
    assert_eq!(bundle.wire_edges().len(), 4);
    let mut runtime = BaseRuntime::default();
    let [a, b] = protocols();
    runtime.register_protocol(a, graph).unwrap();
    runtime.register_protocol(b, transport).unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let options = BundleMountOptions::default().with_tags(CONTROL_TAGS);
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    let mut partial = BaseRuntime::default();
    partial
        .register_protocol(protocols()[0].clone(), graph)
        .unwrap();
    let tool = mount
        .live_nodes()
        .find(|&node| {
            mount
                .custom_wire_endpoint(node)
                .is_some_and(|endpoint| endpoint.role() == "Tool")
        })
        .unwrap();
    assert!(
        partial
            .attach_bundle(&mut tree, &mut store, &mount)
            .is_err()
    );
    assert!(
        partial
            .dispatch_wire(&mount, &mut tree, &mut store, tool, true.into())
            .is_err()
    );
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    for reload in [false, true] {
        if reload {
            runtime
                .reload_bundle(
                    &mut tree,
                    &mut store,
                    &mut mount,
                    &image(&SOURCE.replace("custom", "reloaded")),
                    "Main",
                    options,
                )
                .unwrap();
        }
        let nodes = |role: &str| {
            mount
                .live_nodes()
                .filter(|&id| {
                    mount
                        .custom_wire_endpoint(id)
                        .is_some_and(|p| p.role() == role)
                })
                .collect::<Vec<_>>()
        };
        for role in ["Tool", "Play"] {
            let src = nodes(role);
            assert_eq!(src.len(), 1);
            runtime
                .dispatch_wire(&mount, &mut tree, &mut store, src[0], true.into())
                .unwrap();
        }
        for (role, count, expected) in [("Canvas", 1, "drawn"), ("Meter", 2, "playing")] {
            let targets = nodes(role);
            assert_eq!(targets.len(), count);
            for node in targets {
                assert_eq!(tree.text_content(node).unwrap().as_str(), expected);
            }
        }
    }
}
#[test]
fn nominal_roles_reject_wrong_hosts_owners_and_counts() {
    for bad in [
        SOURCE.replace("frame @wire(studio_ctl", "row @wire(studio_ctl"),
        SOURCE.replace(
            "studio_ctl::BezierGraph::Tool",
            "audio_ctl::Transport::Play",
        ),
        SOURCE.replace("frame @wire(studio_ctl::BezierGraph::Tool)", "frame"),
        SOURCE.replace(r#"text("custom")"#, "frame"),
    ] {
        let out = compile(&bad);
        assert!(
            out.diagnostics.iter().any(|d| d.code == "E205"),
            "{:?}",
            out.diagnostics
        );
    }
}

#[test]
fn wrapper_ports_are_proved_before_linking() {
    let port = "inout active: Bool = state(false)";
    for replacement in ["", "inout active: Int = state(0)", "active: Bool = false"] {
        let out = compile(&SOURCE.replace(port, replacement));
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code == "E205" && d.message.contains("active")),
            "{:?}",
            out.diagnostics
        );
    }
    let [p, q] = protocols();
    let output = ControllerProtocol::new(p.namespace(), p.controller(), p.roles().to_vec())
        .with_port("active", "Bool", true, false);
    assert_ne!(p.protocol_hash(), output.protocol_hash());
    let out = compile_with(SOURCE, [output, q]);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "E205" && d.message.contains("out active")),
        "{:?}",
        out.diagnostics
    );
}
#[test]
fn required_nominal_slot_accepts_a_caller_or_forwarded_root() {
    let required = SOURCE.replace(r#" { text("empty") }"#, " ");
    for source in [required.clone(),required.replace("export component Main()", "component Wrapper() { Graph() { fill canvas => slot outer } }\nexport component Main()").replace("Graph() { fill canvas {", "Wrapper() { fill outer {")] {
        let out=compile(&source);
        assert!(out.fretb.is_some(),"{:?}",out.diagnostics);
        let image=FretBundle::from_fretb(&out.fretb.unwrap(),&Default::default()).unwrap();
        let mut tree=UiTree::new();let mut store=DataStore::new();
        let mount=image.mount("Main",&mut tree,&mut store,BundleMountOptions::default().with_tags(CONTROL_TAGS)).unwrap();
        mount.validate_protocols(&protocols()).unwrap();
    }
    let absent = compile(&required.replace(r#" { fill canvas { text("custom") } }"#, ""));
    assert!(absent.fretb.is_none(), "{:?}", absent.diagnostics);
}
#[test]
fn empty_controller_registration_is_checked_before_attachment() {
    let optional = ControllerProtocol::new(
        "studio_ctl",
        "Canvas",
        vec![ProtocolRole::new("Item", 0, None, &["row"])],
    );
    let src = "@fret(1)\ncomponent View() wraps studio_ctl::Canvas { col }\nexport component Main() { View() }";
    let out = compile_with(src, [optional.clone()]);
    let image = FretBundle::from_fretb(
        &out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics)),
        &Default::default(),
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut runtime = BaseRuntime::default();
    let mut options = BundleMountOptions::default().with_tags(CONTROL_TAGS);
    options.capture_properties = true;
    let mount = image.mount("Main", &mut tree, &mut store, options).unwrap();
    assert!(runtime.attach(&mut tree, &mut store, &mount).is_err());
    runtime.register_protocol(optional, graph).unwrap();
    runtime.attach(&mut tree, &mut store, &mount).unwrap();
    let required = ControllerProtocol::new(
        "studio_ctl",
        "Canvas",
        vec![ProtocolRole::new("Item", 1, None, &["row"])],
    );
    assert!(
        mount
            .validate_protocols(std::slice::from_ref(&required))
            .is_err()
    );
    let source = src
        .replace("View() wraps", "View(items: List<Int>) wraps")
        .replace(
            "{ col }",
            "{ col { for item in items key item { row @wire(studio_ctl::Canvas::Item) } } }",
        )
        .replace("{ View() }", "{ View(items: []) }");
    let out = compile_with(&source, [required]);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code == "E205" && d.message.contains("cardinality")),
        "{:?}",
        out.diagnostics
    );
}
#[test]
fn paired_routes_are_scoped_by_instance_not_target_order() {
    let protocol = ControllerProtocol::new(
        "studio_ctl",
        "Pairs",
        vec![
            ProtocolRole::new("Tool", 1, None, &["row"]).with_edge(Edge::PairedRole, "Canvas"),
            ProtocolRole::new("Canvas", 1, None, &["text"]),
        ],
    );
    let src = r#"@fret(1)
component View() wraps studio_ctl::Pairs {
    col {
        row(key: "ta",item_key:"A") @wire(studio_ctl::Pairs::Tool)
        row(key: "tb",item_key:"B") @wire(studio_ctl::Pairs::Tool)
        text("B",key:"cb",item_key:"B") @wire(studio_ctl::Pairs::Canvas)
        text("A",key:"ca",item_key:"A") @wire(studio_ctl::Pairs::Canvas)
    }
}
export component Main() { View() }"#;
    for replacement in [r#"key:"cb",item_key:"A""#, r#"key:"cb",item_key:"C""#] {
        let bad = src.replace(r#"key:"cb",item_key:"B""#, replacement);
        let out = compile_with(&bad, [protocol.clone()]);
        let image = FretBundle::from_fretb(&out.fretb.unwrap(), &Default::default()).unwrap();
        assert!(
            image
                .mount(
                    "Main",
                    &mut UiTree::new(),
                    &mut DataStore::new(),
                    BundleMountOptions::default().with_tags(CONTROL_TAGS)
                )
                .is_err()
        );
    }
    let out = compile_with(src, [protocol.clone()]);
    let image = FretBundle::from_fretb(
        &out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics)),
        &Default::default(),
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut runtime = BaseRuntime::default();
    runtime.register_protocol(protocol, graph).unwrap();
    let mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    let tool = tree.find_by_key(mount.root(), "ta").unwrap();
    runtime
        .dispatch_wire(&mount, &mut tree, &mut store, tool, true.into())
        .unwrap();
    for (key, expected) in [("ca", "drawn"), ("cb", "B")] {
        assert_eq!(
            tree.text_content(tree.find_by_key(mount.root(), key).unwrap())
                .unwrap()
                .as_str(),
            expected
        );
    }
}
#[test]
fn multiple_secondary_roles_are_ambiguous() {
    let p = ControllerProtocol::new(
        "studio_ctl",
        "Pairs",
        vec![
            ProtocolRole::new("Tool", 1, None, &["row"])
                .with_edge(Edge::KitMultiRole, "Canvas")
                .with_edge(Edge::KitMultiRole, "Tool"),
            ProtocolRole::new("Canvas", 1, None, &["text"]),
        ],
    );
    assert!(!p.is_valid());
    assert!(ControlCatalog::default().register_protocol(p).is_err());
}

#[test]
fn forwarding_adds_a_nominal_role_to_a_plain_inner_outlet() {
    let p = ControllerProtocol::new(
        "studio_ctl",
        "Preview",
        vec![ProtocolRole::new("Canvas", 0, Some(1), &["text"])],
    );
    let source = r#"@fret(1)
component Leaf() wraps studio_ctl::Preview { col { slot inner } }
component Wrapper() { Leaf() { fill inner => slot outer(wire: studio_ctl::Preview::Canvas) { text("inline") } } }
export component Main() { col { Wrapper(); Wrapper() { fill outer { text("caller") } } } }
"#;
    let out = compile_with(source, [p.clone()]);
    let image = FretBundle::from_fretb(
        &out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics)),
        &Default::default(),
    )
    .unwrap();
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    mount.validate_protocols(std::slice::from_ref(&p)).unwrap();
    assert_eq!(
        mount
            .live_nodes()
            .filter(|&id| mount
                .custom_wire_endpoint(id)
                .is_some_and(|e| e.role() == "Canvas"))
            .count(),
        2
    );
    let out = compile_with(&source.replace(r#"text("inline")"#, "row"), [p]);
    assert!(out.diagnostics.iter().any(|d| d.code == "E205"));
}

#[test]
fn losing_the_last_required_endpoint_rejects_refresh_and_reload() {
    let protocol = ControllerProtocol::new(
        "studio_ctl",
        "Preview",
        vec![ProtocolRole::new("Canvas", 1, None, &["text"])],
    );
    let src = r#"@fret(1)
extern hide: Bool = "hide"
component View() wraps studio_ctl::Preview {
    col { slot body { text("live") @wire(studio_ctl::Preview::Canvas) } }
}
export component Main() { View() { fill body when hide {} } }
"#;
    let image = |source: &str| {
        let out = compile_with(source, [protocol.clone()]);
        FretBundle::from_fretb(
            &out.fretb.unwrap_or_else(|| panic!("{:?}", out.diagnostics)),
            &Default::default(),
        )
        .unwrap()
    };
    let bundle = image(src);
    let mut store = DataStore::new();
    let mut tree = UiTree::new();
    let mut runtime = BaseRuntime::default();
    let flag = store.path("hide");
    let paths = [flag];
    let options = BundleMountOptions::default()
        .with_tags(CONTROL_TAGS)
        .with_extern_paths(&paths);
    runtime.register_protocol(protocol.clone(), graph).unwrap();
    let _ = store.set(flag, true.into());
    let empty = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    assert!(
        runtime
            .attach_bundle(&mut tree, &mut store, &empty)
            .is_err()
    );
    let _ = store.set(flag, false.into());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, options)
        .unwrap();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    let canvas = mount
        .live_nodes()
        .find(|&n| mount.custom_wire_endpoint(n).is_some())
        .unwrap();
    let _ = store.set(flag, true.into());
    assert!(
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .is_err()
    );
    assert!(mount.custom_wire_endpoint(canvas).is_some());
    assert!(
        runtime
            .reload_bundle(
                &mut tree,
                &mut store,
                &mut mount,
                &image(&src.replace("live", "new")),
                "Main",
                options
            )
            .is_err()
    );
    assert!(mount.custom_wire_endpoint(canvas).is_some());
    let _ = store.set(flag, false.into());
    runtime
        .flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
}

fn pair_contract() -> ControllerProtocol {
    ControllerProtocol::new(
        "studio_ctl",
        "Button",
        vec![
            ProtocolRole::new("Tool", 0, None, &["row"]).with_edge(Edge::PairedRole, "Canvas"),
            ProtocolRole::new("Canvas", 0, None, &["text"]),
        ],
    )
}

fn pair_image(source: &str) -> FretBundle {
    let output = compile_with(source, [pair_contract()]);
    FretBundle::from_fretb(
        &output
            .fretb
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics)),
        &Default::default(),
    )
    .unwrap()
}

#[test]
fn nominal_button_pairs_by_typed_loop_key() {
    for (ty, first, second) in [
        ("String", r#""a""#, r#""b""#),
        ("Int", "1", "2"),
        ("U64", "1u64", "2u64"),
    ] {
        let source = format!(
            r#"@fret(1)
component View(tools: List<{ty}>, canvases: List<{ty}>) wraps studio_ctl::Button {{
    col {{
        for tool in tools key tool {{ row @wire(studio_ctl::Button::Tool) }}
        for canvas in canvases key canvas {{ text("ready") @wire(studio_ctl::Button::Canvas) }}
    }}
}}
export component Main() {{ View(tools: [{first}, {second}], canvases: [{second}, {first}]) }}"#
        );
        let mut tree = UiTree::new();
        let mut store = DataStore::new();
        let mount = pair_image(&source)
            .mount(
                "Main",
                &mut tree,
                &mut store,
                BundleMountOptions::default().with_tags(CONTROL_TAGS),
            )
            .unwrap();
        let mut runtime = BaseRuntime::default();
        runtime.register_protocol(pair_contract(), graph).unwrap();
        let nodes = |role: &str| {
            mount
                .live_nodes()
                .filter(|&id| {
                    mount
                        .custom_wire_endpoint(id)
                        .is_some_and(|endpoint| endpoint.role() == role)
                })
                .collect::<Vec<_>>()
        };
        let tools = nodes("Tool");
        let canvases = nodes("Canvas");
        assert_eq!((tools.len(), canvases.len()), (2, 2));
        assert!(
            runtime
                .dispatch_wire(&mount, &mut tree, &mut store, tools[0], true.into())
                .is_err()
        );
        runtime
            .attach_bundle(&mut tree, &mut store, &mount)
            .unwrap();
        runtime
            .dispatch_wire(&mount, &mut tree, &mut store, tools[0], true.into())
            .unwrap();
        assert_eq!(tree.text_content(canvases[0]).unwrap().as_str(), "ready");
        assert_eq!(tree.text_content(canvases[1]).unwrap().as_str(), "drawn");
    }
}

#[test]
fn reactive_pairs_commit_atomically_and_require_an_admitted_epoch() {
    let image = pair_image(
        r#"@fret(1)
extern left: String = "left"
extern right: String = "right"
component View() wraps studio_ctl::Button {
    col {
        row(key:"tool",item_key:"A") @wire(studio_ctl::Button::Tool)
        row(item_key:"B") @wire(studio_ctl::Button::Tool)
        text("left",key:"first",item_key:left) @wire(studio_ctl::Button::Canvas)
        text("right",key:"second",item_key:right) @wire(studio_ctl::Button::Canvas)
    }
}
export component Main() { View() }"#,
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let paths = [store.path("left"), store.path("right")];
    let set = |store: &mut DataStore, left: &str, right: &str| {
        let _ = store.set(paths[0], left.into());
        let _ = store.set(paths[1], right.into());
    };
    set(&mut store, "A", "B");
    let mut mount = image
        .mount(
            "Main",
            &mut tree,
            &mut store,
            BundleMountOptions::default()
                .with_tags(CONTROL_TAGS)
                .with_extern_paths(&paths),
        )
        .unwrap();
    let mut runtime = BaseRuntime::default();
    runtime.register_protocol(pair_contract(), graph).unwrap();
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    let tool = tree.find_by_key(mount.root(), "tool").unwrap();
    let second = tree.find_by_key(mount.root(), "second").unwrap();
    set(&mut store, "B", "A");
    runtime
        .flush_bundle(&mut tree, &mut store, &mut mount)
        .unwrap();
    runtime
        .dispatch_wire(&mount, &mut tree, &mut store, tool, true.into())
        .unwrap();
    assert_eq!(tree.text_content(second).unwrap().as_str(), "drawn");
    let epoch = mount.structure_generation();
    set(&mut store, "A", "A");
    assert!(
        runtime
            .flush_bundle(&mut tree, &mut store, &mut mount)
            .is_err()
    );
    assert_eq!(mount.structure_generation(), epoch);
    runtime
        .dispatch_wire(&mount, &mut tree, &mut store, tool, true.into())
        .unwrap();
    set(&mut store, "A", "B");
    mount.flush(&mut tree, &mut store).unwrap();
    assert!(
        runtime
            .dispatch_wire(&mount, &mut tree, &mut store, tool, true.into())
            .is_err()
    );
    runtime
        .attach_bundle(&mut tree, &mut store, &mount)
        .unwrap();
    runtime
        .dispatch_wire(&mount, &mut tree, &mut store, tool, true.into())
        .unwrap();
}

#[test]
fn secondary_roles_require_compatible_hosts_and_count_against_limits() {
    let contract = |hosts: &[&str], limit| {
        ControllerProtocol::new(
            "audio_ctl",
            "Transport",
            vec![
                ProtocolRole::new("Play", 1, Some(1), &["frame"])
                    .with_edge(Edge::KitMultiRole, "Meter"),
                ProtocolRole::new("Meter", 1, Some(limit), hosts),
            ],
        )
    };
    assert!(!contract(&["text"], 2).is_valid());
    let [graph_protocol, _] = protocols();
    let out = compile_with(SOURCE, [graph_protocol, contract(&["text", "frame"], 2)]);
    assert!(
        out.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E205"
                && diagnostic.message.contains("cardinality"))
    );
}

#[test]
fn nominal_host_is_the_concrete_component_root() {
    let source = SOURCE
        .replace(
            "component Graph",
            "component Host() { frame }\ncomponent Graph",
        )
        .replace("frame @wire(studio_ctl", "Host() @wire(studio_ctl");
    let output = compile(&source);
    let bundle = FretBundle::from_fretb(
        &output
            .fretb
            .unwrap_or_else(|| panic!("{:?}", output.diagnostics)),
        &Default::default(),
    )
    .unwrap();
    let mount = bundle
        .mount(
            "Main",
            &mut UiTree::new(),
            &mut DataStore::new(),
            BundleMountOptions::default().with_tags(CONTROL_TAGS),
        )
        .unwrap();
    mount.validate_protocols(&protocols()).unwrap();
    let wrong = compile(&source.replace("Host() { frame }", "Host() { row }"));
    assert!(
        wrong
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "E205")
    );
}

#[test]
fn forwarding_a_new_wire_requires_a_wired_fallback_or_caller() {
    let protocol = ControllerProtocol::new(
        "studio_ctl",
        "Preview",
        vec![ProtocolRole::new("Canvas", 0, Some(1), &["text"])],
    );
    for fallback in ["", " { text(\"plain\") }"] {
        let source = format!(
            r#"@fret(1)
component Leaf() wraps studio_ctl::Preview {{ col {{ slot inner{fallback} }} }}
component Wrapper() {{ Leaf() {{ fill inner => slot outer(wire: studio_ctl::Preview::Canvas) }} }}
export component Main() {{ Wrapper() }}"#
        );
        let output = compile_with(&source, [protocol.clone()]);
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "E410"
                    && diagnostic.message.contains("requires a fill")),
            "{:?}",
            output.diagnostics
        );
        for valid in [
            source.replace(
                "Main() { Wrapper()",
                "Main() { Wrapper() { fill outer { text(\"caller\") } }",
            ),
            source.replace("::Canvas)", "::Canvas) { text(\"wired\") }"),
        ] {
            let output = compile_with(&valid, [protocol.clone()]);
            assert!(output.fretb.is_some(), "{:?}", output.diagnostics);
        }
    }
}
