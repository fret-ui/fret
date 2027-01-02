use fret_base::{BaseRuntime, CONTROL_TAGS};
use fret_core::{
    UiTree,
    text::{Blob, TextLayoutCache},
};
use fret_data::{DataStore, patch::MountOptions};
use fret_graph::{GRAPH_CANVAS_TAG, jellyflow};
use fret_host::{
    AppHost, HostBackend,
    session::{HostConfig, HostedSurface},
};
use std::sync::Arc;

mod app;
mod capture;
#[path = "../support/package.rs"]
mod package;
#[cfg(test)]
mod tests;

use app::Workbench;
pub(super) use capture::capture;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const SOURCE: &str = include_str!("workbench.fret");
const WIDTH: u32 = 1440;
const HEIGHT: u32 = 860;

fn fonts() -> TextLayoutCache {
    let mut cache = TextLayoutCache::new();
    for bytes in [
        include_bytes!("../../../../registries/fret-ui-app/fonts/InterVariable.ttf").as_slice(),
        include_bytes!("../../../../registries/fret-ui-app/fonts/JetBrainsMonoVariable.ttf")
            .as_slice(),
    ] {
        cache.register_font_blob(Blob::new(Arc::new(bytes)));
    }
    cache
}

fn build() -> Result<(Workbench, Box<HostedSurface>)> {
    let tags = [CONTROL_TAGS, &[GRAPH_CANVAS_TAG]].concat();
    let module = package::compile(
        "workbench.fret",
        &[("workbench.fret", SOURCE)],
        &[("studio", "fret-ui-studio"), ("icons", "fret-ui-icons")],
        &tags,
    )?
    .compile(&tags)?;
    #[cfg(test)]
    assert!(
        module.type_graph().warnings().is_empty(),
        "{:?}",
        module.type_graph().warnings()
    );
    let mut tree = UiTree::new();
    let mut store = DataStore::new();
    let mount = module.mount(
        &mut tree,
        &mut store,
        "Workbench",
        MountOptions::default().with(|options| options.track_changes = true),
    )?;
    let root = mount.root();
    let mut controls = BaseRuntime::default();
    controls.attach(&mut tree, &mut store, &mount)?;
    let app = Workbench::new(&mut tree, mount)?;
    app.publish(&mut store);
    Ok((
        app,
        Box::new(HostedSurface::new(tree, store, controls, root)),
    ))
}

pub(super) fn run(backend: HostBackend) -> Result<()> {
    let (app, ui) = build()?;
    let mut config = HostConfig::new("Studio / Shader Compositor", WIDTH, HEIGHT);
    config.backend = backend;
    AppHost::new(config, ui)
        .with_text_cache(Box::new(fonts()))
        .run(app)?;
    Ok(())
}
