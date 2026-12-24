use super::{HostedSurface, driver::suspend_surface};
#[cfg(feature = "hot-reload")]
use crate::hot_reload::{LiveBlueprint, ReloadOutcome};
use crate::{HostApp, SurfaceId, UiSurfaceRuntime};
#[cfg(feature = "hot-reload")]
use fret_core::{InputEvent, PointerId};
use fret_core::{behaviors::KeepLifecycle, text::TextLayoutCache};
#[cfg(feature = "hot-reload")]
use fret_data::asset::{AssetBytes, AssetUri, MemoryAssetProvider};
use fret_data::{
    BlueprintError,
    blueprint::parse_blueprint_with_tags,
    patch::{MountDelta, MountedBlueprint},
};
use std::collections::HashMap;

#[path = "panels.rs"]
mod panels;
use panels::{KIT_PANEL, Panels, SOURCE, fixture};
const SURFACE: SurfaceId = SurfaceId(42);

struct PanelApp {
    mount: MountedBlueprint,
    panels: Panels,
    final_delta: Option<MountDelta>,
}

impl HostApp for PanelApp {
    fn frame_mounts(&mut self, id: SurfaceId) -> impl Iterator<Item = &mut MountedBlueprint> {
        (id == SURFACE).then_some(&mut self.mount).into_iter()
    }

    fn flush_surface_mounts(
        &mut self,
        id: SurfaceId,
        runtime: &mut UiSurfaceRuntime<'_>,
    ) -> Result<(), BlueprintError> {
        assert_eq!(id, SURFACE);
        runtime.flush_with_mount_deltas([&mut self.mount], self.panels.receive())
    }

    fn on_surface_destroyed(&mut self, id: SurfaceId, ui: &mut HostedSurface) {
        assert_eq!(id, SURFACE);
        assert_eq!(self.mount.root(), ui.root);
        assert!(ui.tree.kind(ui.root).is_some());
        let delta = self.mount.unmount(&mut ui.tree, &mut ui.store);
        self.panels.receive()(&mut ui.tree, &ui.store, &self.mount, &delta);
        assert!(self.final_delta.replace(delta).is_none());
    }
}

#[cfg(feature = "hot-reload")]
#[test]
fn app_flush_dispatches_before_input_and_after_hot_reload() {
    let blueprint = parse_blueprint_with_tags(SOURCE, &[KIT_PANEL]).unwrap();
    let uri = AssetUri::new("panel.fret").unwrap();
    let mut live = LiveBlueprint::new(uri.clone(), &blueprint).with_load_config(
        fret_data::asset::AssetLoaderConfig::default().with_custom_tags(&[KIT_PANEL]),
    );
    let (mut ui, mount, input, panel) = fixture(blueprint);
    let mut text = TextLayoutCache::new();
    let mut app = PanelApp {
        mount,
        panels: Panels::default(),
        final_delta: None,
    };
    let pointer_move = InputEvent::PointerMove {
        id: PointerId::Mouse,
        point: [4.0, 4.0],
        delta: [0.0, 0.0],
    };
    ui.prepare_input_layout(SURFACE, &pointer_move, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(ui.tree.bounds(panel).unwrap().height, 12.0);

    let mut assets = MemoryAssetProvider::default();
    let revised = SOURCE.replace("panel_height: height", "panel_height: 36");
    assets
        .insert(
            uri.as_str(),
            AssetBytes::Shared(revised.into_bytes().into()),
        )
        .unwrap();
    assert_eq!(
        live.reload(
            &mut assets,
            &mut ui.tree,
            ui.root,
            &mut ui.store,
            &mut app.mount
        )
        .unwrap(),
        ReloadOutcome::Applied
    );
    ui.step_with_app(SURFACE, input, &mut text, &mut app)
        .unwrap();
    assert_eq!(app.panels.heights.get(&panel), Some(&36));
    assert_eq!(ui.tree.bounds(panel).unwrap().height, 36.0);

    let final_delta = app.mount.unmount(&mut ui.tree, &mut ui.store);
    assert_eq!(final_delta.removed, [panel]);
    ui.flush_mounts_with_app(SURFACE, None, &mut text, &mut app)
        .unwrap();
    assert_eq!(app.panels.heights.get(&panel), Some(&36));
    app.panels.receive()(&mut ui.tree, &ui.store, &app.mount, &final_delta);
    assert!(app.panels.heights.is_empty());
}

#[test]
fn destroying_surface_delivers_final_mount_delta_while_owners_are_live() {
    let (mut ui, mount, _, panel) =
        fixture(parse_blueprint_with_tags(SOURCE, &[KIT_PANEL]).unwrap());
    let mut text = TextLayoutCache::new();
    let mut app = PanelApp {
        mount,
        panels: Panels::default(),
        final_delta: None,
    };
    ui.flush_mounts_with_app(SURFACE, None, &mut text, &mut app)
        .unwrap();
    assert_eq!(app.panels.heights.get(&panel), Some(&12));

    let mut surfaces = HashMap::from([(SURFACE, (Box::new(ui), KeepLifecycle::Keep))]);
    let mut clipboard = Default::default();
    for lifecycle in [KeepLifecycle::Keep, KeepLifecycle::Release] {
        surfaces.get_mut(&SURFACE).unwrap().1 = lifecycle;
        suspend_surface(
            &mut app,
            &mut clipboard,
            &mut surfaces,
            (crate::HostWindowId::PRIMARY, SURFACE),
            &mut text,
        );
        assert!(app.final_delta.is_none());
        assert_eq!(app.panels.heights.get(&panel), Some(&12));
    }

    surfaces.get_mut(&SURFACE).unwrap().1 = KeepLifecycle::Destroy;
    suspend_surface(
        &mut app,
        &mut clipboard,
        &mut surfaces,
        (crate::HostWindowId::PRIMARY, SURFACE),
        &mut text,
    );
    assert!(!surfaces.contains_key(&SURFACE));
    assert!(app.panels.heights.is_empty());
    assert_eq!(app.final_delta.as_ref().unwrap().removed, [panel]);
    suspend_surface(
        &mut app,
        &mut clipboard,
        &mut surfaces,
        (crate::HostWindowId::PRIMARY, SURFACE),
        &mut text,
    );
}
