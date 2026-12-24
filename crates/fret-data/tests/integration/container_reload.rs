use fret_core::{UiTree, layout::ViewportMetrics};
use fret_data::{
    DataStore,
    runtime::{FretBundle, MountedBundle},
};

#[test]
fn structural_reload_keeps_container_values_live_and_spacers_follow_the_flow_axis() {
    use fret_core::layout::LayoutPass;

    let source = r#"@fret(1)
export component Main() {
    col &host(w: 100vw, h: 100px) @container(axis: .inline) {
        flow &fields(dir: .row, w: 80px, h: 80px) {
            when container.w > 100px { dir: .col }
            frame(w: 10px, h: 10px)
            spacer &gap
            frame &last(w: 10px, h: 10px)
        }
        frame &probe(w: 10px, h: 10px) {
            when container.w > 100px { w: container.w / 2 }
        }
    }
}
"#;
    let bundle = FretBundle::compile_single_module(source).unwrap();
    let (mut tree, mut store) = (UiTree::new(), DataStore::new());
    let mut mount = bundle
        .mount("Main", &mut tree, &mut store, Default::default())
        .unwrap();
    let [fields, last, probe] =
        ["fields", "last", "probe"].map(|name| mount.named_node(name).unwrap());
    let revision = mount.structure_generation();
    let check = |mount: &mut MountedBundle,
                 tree: &mut UiTree,
                 store: &mut DataStore,
                 width,
                 expected_width,
                 position| {
        let pass = || LayoutPass::new(ViewportMetrics::new([width, 100.0]));
        tree.layout(pass());
        mount.flush(tree, store).unwrap();
        tree.layout(pass());
        let field = tree.local_bounds(fields).unwrap();
        let last = tree.local_bounds(last).unwrap();
        assert_eq!([last.x - field.x, last.y - field.y], position);
        assert_eq!(tree.local_bounds(probe).unwrap().width, expected_width);
    };
    check(&mut mount, &mut tree, &mut store, 180.0, 90.0, [0.0, 70.0]);
    let changed = source.replace(
        "frame &probe",
        "frame(w: 1px, h: 1px)\n        frame &probe",
    );
    let changed = FretBundle::compile_single_module(&changed).unwrap();
    mount
        .reload(&changed, "Main", &mut tree, &mut store, Default::default())
        .unwrap();
    assert_ne!(mount.structure_generation(), revision);
    assert_eq!(mount.named_node("probe"), Some(probe));
    check(&mut mount, &mut tree, &mut store, 140.0, 70.0, [0.0, 70.0]);
    check(&mut mount, &mut tree, &mut store, 90.0, 10.0, [70.0, 0.0]);
    check(&mut mount, &mut tree, &mut store, 160.0, 80.0, [0.0, 70.0]);
}
