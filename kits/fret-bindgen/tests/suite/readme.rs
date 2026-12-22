use std::{error::Error, fmt, path::Path};

use fret_bindgen::{Options, generate};
use fret_core::{
    SeatId,
    semantics::{SemanticActionRequest, SemanticsActions, SemanticsRole},
};
use fret_tooling::project::{MemoryPackageFs, compile_project};

pub mod hud_ui {
    include!("../fixtures/readme_hud_ui.rs");
}

mod fret {
    pub use fret_core as core;
    pub use fret_data as data;
    pub mod prelude {
        pub use fret_base::UiSession;
    }
}

impl fmt::Debug for hud_ui::Entries {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Entries")
    }
}

#[test]
fn quick_taste_compiles_with_generated_bindings_and_casts() {
    let readme = include_str!("../../../../README.md").replace("\r\n", "\n");
    let (_, quick_taste) = readme
        .split_once("\n## Quick Taste")
        .expect("README Quick Taste section");
    let (quick_taste, _) = quick_taste.split_once("\n## ").unwrap();
    let mut manifests = snippets(quick_taste, "toml");
    let mut modules = snippets(quick_taste, "fret");
    let mut files = MemoryPackageFs::new();
    files.insert_text("quick_taste/fret.toml", manifests.next().unwrap());
    files.insert_text("quick_taste/src/hud.fret", modules.next().unwrap());
    assert!(manifests.next().is_none());
    assert!(modules.next().is_none());
    let compiled = compile_project(&files, Path::new("quick_taste"), |path| {
        path.to_string_lossy().into_owned()
    })
    .unwrap();
    let fretb = compiled
        .fretb()
        .unwrap_or_else(|| panic!("{:?}", compiled.diagnostics));
    let bindings = generate(&compiled.blueprint().unwrap().unwrap(), &Options::default()).unwrap();
    // Compile the generated API alongside the consumer. Public test modules do not
    // need the lint attributes the generator emits for application-private modules.
    assert!(
        bindings
            .code
            .lines()
            .filter(|line| {
                !matches!(
                    line.strip_prefix("#["),
                    Some("allow(dead_code)]" | "allow(deprecated)]")
                )
            })
            .eq(include_str!("../fixtures/readme_hud_ui.rs").lines()),
        "README bindings changed; refresh readme_hud_ui.rs with fret bindgen"
    );

    let mut rust = snippets(quick_taste, "rust");
    assert_snippet(
        "setup",
        &rust
            .next()
            .unwrap()
            .replace("include_bytes!(\"hud.fretb\")", "fretb"),
    );
    assert_snippet("frame", rust.next().unwrap());
    assert!(rust.next().is_none());
    exercise_consumer(fretb).unwrap();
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

fn assert_snippet(name: &str, snippet: &str) {
    let source = include_str!("readme.rs").replace("\r\n", "\n");
    let (_, tested) = source
        .split_once(&format!("// Quick Taste {name}\n"))
        .unwrap();
    let (tested, _) = tested.split_once("// End Quick Taste").unwrap();
    let first = tested.lines().next().unwrap();
    let indent = &first[..first.len() - first.trim_start().len()];
    let tested = tested
        .trim_end()
        .lines()
        .map(|line| line.strip_prefix(indent).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(
        tested, snippet,
        "README Quick Taste {name} differs from the compiled consumer"
    );
}

struct Player {
    mana: i64,
}

#[derive(Default)]
struct GameWorld {
    casts: Vec<u64>,
}

impl GameWorld {
    fn try_cast(&mut self, slot: u64) {
        self.casts.push(slot);
    }
}

fn exercise_consumer(fretb: &[u8]) -> Result<(), Box<dyn Error>> {
    let font_bytes: &[u8] = &[];
    let mut player = Player { mana: 30 };
    let mut game_world = GameWorld::default();

    // Quick Taste setup
    use fret::data::runtime::{BundleMountOptions, FretBundle};
    use fret::prelude::UiSession;
    use hud_ui::{Bindings, Entries, HOST_ACTION_NAMES, HOST_SCHEMA_HASH, ViewModel};

    let mut ui = UiSession::new();
    ui.text_mut().register_font_bytes(font_bytes);
    let bundle = FretBundle::from_fretb(fretb, &Default::default())?;
    let bindings = Bindings::bind(&bundle, ui.store_mut())?;
    let mut view_model = ViewModel::bind(&bundle, ui.store_mut())?;
    view_model.set_player_mana(player.mana);
    view_model.sync_to_store(ui.store_mut())?;

    let mut mount = ui.mount_bundle(
        &bundle,
        Entries::SKILLBAR,
        BundleMountOptions::default()
            .with_extern_paths(&bindings.paths.extern_paths())
            .with_actions(HOST_ACTION_NAMES)
            .with(|options| options.host_schema_hash = Some(HOST_SCHEMA_HASH)),
    )?;
    // End Quick Taste

    let logical_size = [320.0, 160.0];
    let scale = 1.0;
    let dt = 0.0;
    for activate in [false, true] {
        if activate {
            assert!(game_world.casts.is_empty());
            let target = mount
                .live_nodes()
                .find(|&node| {
                    ui.tree().semantic_node(node).is_some_and(|semantic| {
                        semantic.role == SemanticsRole::Button
                            && semantic.label.as_deref() == Some("Cast Rift (30 MP)")
                    })
                })
                .expect("mounted cast button");
            let request =
                SemanticActionRequest::new(ui.tree(), target, SemanticsActions::ACTIVATE, None);
            let runtime = ui.runtime();
            assert!(
                runtime
                    .controls
                    .dispatch_semantic_detailed(
                        runtime.frame.tree,
                        runtime.frame.store,
                        mount.root(),
                        SeatId::PRIMARY,
                        request,
                    )
                    .handled
            );
            player.mana = 47;
        }
        // Quick Taste frame
        use fret::core::layout::ViewportMetrics;
        use fret::data::frame::SurfaceFrameInput;
        use hud_ui::Action;

        view_model.set_player_mana(player.mana);
        view_model.sync_to_store(ui.store_mut())?;

        let input =
            SurfaceFrameInput::new(mount.root(), ViewportMetrics::new(logical_size), scale, dt);
        ui.step_bundle(&mut mount, input)?;

        let published = ui
            .runtime()
            .publish_with_bundles([], [&mut mount], |_, _, _, _| {})?;
        for raw in published.into_actions() {
            if let Some(Action::HudCast(slot_id)) = bindings.decode_action(&raw) {
                game_world.try_cast(slot_id);
            }
        }
        // End Quick Taste
    }
    assert_eq!(game_world.casts, [1]);
    assert_eq!(
        bindings.paths.writer(ui.store_mut()).get_player_mana(),
        Some(47)
    );
    Ok(())
}

#[test]
fn modular_workbench_recipe_generates_stable_typed_bindings() -> Result<(), Box<dyn Error>> {
    let readme = include_str!("../../README.md").replace("\r\n", "\n");
    let (_, recipe) = readme.split_once("## Build a modular workbench").unwrap();
    let mut sources = snippets(recipe, "fret");
    let mut files = vec![(
        "fret.toml".to_owned(),
        snippets(recipe, "toml").next().unwrap().as_bytes().to_vec(),
    )];
    for name in ["main", "panels", "inspector"] {
        files.push((
            format!("src/{name}.fret"),
            sources.next().unwrap().as_bytes().to_vec(),
        ));
    }
    assert!(sources.next().is_none());
    let blueprint = fret_data::UiBlueprint::from_package_files("", files)?;
    let options = Options::default().with(|o| o.module = Some("workbench".into()));
    let generated = generate(&blueprint, &options)?;
    for token in [
        "pub mod workbench",
        "fn get_document_title",
        "fn set_document_title",
        "pub enum Action",
        "DocumentSave",
    ] {
        assert!(generated.code.contains(token), "{token}");
    }
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("ui.rs");
    assert!(generated.write_if_changed(&path)?);
    generate(&blueprint, &options)?.assert_bindings_in_sync(&path)?;
    assert!(!generated.write_if_changed(&path)?);
    Ok(())
}
