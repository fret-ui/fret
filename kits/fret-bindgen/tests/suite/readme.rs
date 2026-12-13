use std::{env, fs, path::Path, process::Command};

use fret_bindgen::{Options, generate};
use fret_data::parse_blueprint;

#[test]
fn quick_taste_compiles_with_generated_bindings_and_casts() {
    let readme = include_str!("../../../../README.md").replace("\r\n", "\n");
    let (_, quick_taste) = readme
        .split_once("\n## Quick Taste")
        .expect("README Quick Taste section");
    let (quick_taste, _) = quick_taste.split_once("\n## ").unwrap();
    let mut fret = snippets(quick_taste, "fret");
    let blueprint = parse_blueprint(fret.next().unwrap()).unwrap();
    assert!(fret.next().is_none());
    let compiled = blueprint.clone().compile(&[]).unwrap();
    let bindings = generate(&blueprint, &Options::default()).unwrap();
    let mut rust = snippets(quick_taste, "rust");
    let setup = rust.next().unwrap();
    let frame = rust.next().unwrap();
    assert!(rust.next().is_none());

    let consumer = tempfile::tempdir().unwrap();
    let source = consumer.path().join("src");
    fs::create_dir(&source).unwrap();
    fs::write(source.join("hud.fretb"), compiled.fretb_bytes().unwrap()).unwrap();
    fs::write(source.join("hud_ui.rs"), bindings.code).unwrap();
    fs::write(
        source.join("main.rs"),
        format!(
            "{PRELUDE}\n{setup}\n{FRAME_STATE}\n{{ {frame} }}\n{INPUT}\n{{ {frame} }}\n{ASSERTIONS}"
        ),
    )
    .unwrap();

    // Build the production runtime consumer in its own target directory. A nested Cargo
    // invocation cannot rely on the outer test build releasing its target lock.
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates");
    fs::write(
        consumer.path().join("Cargo.toml"),
        format!(
            r#"[package]
name = "readme-quick-taste"
version = "0.0.0"
edition = "2024"

[dependencies]
fret-base = {{ path = {:?} }}
fret-core = {{ path = {:?} }}
fret-data = {{ path = {:?}, default-features = false }}

[profile.dev]
debug = 0
"#,
            crates.join("fret-base").to_str().unwrap(),
            crates.join("fret-core").to_str().unwrap(),
            crates.join("fret-data").to_str().unwrap(),
        ),
    )
    .unwrap();
    fs::write(
        consumer.path().join("Cargo.lock"),
        include_bytes!("../../../Cargo.lock"),
    )
    .unwrap();
    let target = env::var_os("CARGO_TARGET_DIR").map_or_else(
        || consumer.path().join("target"),
        |target| {
            std::path::absolute(target)
                .unwrap()
                .join("readme-quick-taste")
        },
    );
    let output = Command::new(env!("CARGO"))
        .current_dir(consumer.path())
        .env("CARGO_TARGET_DIR", target)
        .args(["run", "--offline", "--quiet"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "README Quick Taste consumer failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn snippets<'a>(markdown: &'a str, language: &str) -> impl Iterator<Item = &'a str> {
    let start = format!("```{language}\n");
    let mut rest = markdown;
    std::iter::from_fn(move || {
        let (_, body) = rest.split_once(&start)?;
        let (snippet, tail) = body.split_once("\n```").expect("closing code fence");
        rest = tail;
        Some(snippet)
    })
}

const PRELUDE: &str = r#"
#![deny(warnings)]
#![forbid(unsafe_code)]
mod hud_ui;

use fret_core::{SeatId, UiTree,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole}};
use fret_data::DataStore;

struct Player { mana: i64 }
#[derive(Default)]
struct GameWorld { casts: Vec<u64> }
impl GameWorld {
    fn try_cast(&mut self, slot: u64) { self.casts.push(slot); }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mut player = Player { mana: 30 };
    let mut game_world = GameWorld::default();
"#;

const FRAME_STATE: &str = r#"
    let mut text = Default::default();
    let mut paint = Default::default();
    let mut draw_list = Default::default();
    let root = mount.root();
    let logical_size = [320.0, 160.0];
    let scale = 1.0;
    let dt = 0.0;
"#;

const INPUT: &str = r#"
    assert!(game_world.casts.is_empty());
    let target = mount.live_nodes().find(|&node| {
        tree.semantic_node(node).is_some_and(|semantic| {
            semantic.role == SemanticsRole::Button
                && semantic.label.as_deref() == Some("Cast Rift (30 MP)")
        })
    }).expect("mounted cast button");
    let activate = SemanticActionRequest::new(&tree, target, SemanticsActions::ACTIVATE, None);
    assert!(base.dispatch_semantic_detailed(&mut tree, &mut store, root, SeatId::PRIMARY, activate).handled);
    player.mana = 47;
"#;

const ASSERTIONS: &str = r#"
    assert_eq!(game_world.casts, [1]);
    assert_eq!(bindings.paths.writer(&mut store).get_player_mana(), Some(47));
    Ok(())
}
"#;
