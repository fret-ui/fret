use dockspace::{
    ClosePolicy, DockDocument, DockLayout, DockNode, DockPolicy, DockRoot, DockSurface, Dockspace,
    ExternalKey, ItemId, ItemKeyMap, RootId, SolvedFloating, SurfaceId, UnknownKeyPolicy,
};
use fret_dockspace::SolvedSurface;
use fret_host::{SurfaceId as PaneId, session::HostSession};

use super::{CONSOLE, PREVIEW, Result, SCENE};

pub(super) const SURFACE: SurfaceId = SurfaceId::const_new::<1>();
const PANES: [(PaneId, &str, &str); 3] = [
    (SCENE, "scene", "Scene"),
    (CONSOLE, "console", "Console"),
    (PREVIEW, "preview", "Preview"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PaneItems {
    pub scene: ItemId,
    pub console: ItemId,
    pub preview: ItemId,
}

impl PaneItems {
    fn from_keys<E>(
        mut lookup: impl FnMut(&str) -> std::result::Result<ItemId, E>,
    ) -> std::result::Result<Self, E> {
        let [scene, console, preview] = PANES.map(|(_, key, _)| lookup(key));
        Ok(Self {
            scene: scene?,
            console: console?,
            preview: preview?,
        })
    }
}

pub(super) fn install_workspace(
    host: &mut HostSession,
    snapshot: Option<&[u8]>,
) -> Result<PaneItems> {
    let (mut keys, restored) = if let Some(json) = snapshot {
        let (dock, keys) = read_document(json)?;
        let scene = keys
            .id_of(&ExternalKey::from("scene"))
            .ok_or("Editor workspace is missing the `scene` pane key")?;
        if dock.item_location(scene).is_none() {
            return Err("Scene must remain open".into());
        }
        (keys, Some(dock.to_layout()))
    } else {
        (ItemKeyMap::new(), None)
    };
    // Missing optional keys are bound but absent from the layout until Show.
    let items = PaneItems::from_keys(|key| Ok::<_, String>(keys.ensure_item(key)))?;
    let layout = match restored {
        Some(layout) => layout,
        None => DockLayout::new([DockSurface::new(
            SURFACE,
            DockRoot::new(
                RootId::const_new::<1>(),
                DockNode::central_tabs([items.scene, items.console, items.preview]),
            ),
        )])?,
    };
    host.set_dockspace_document(
        layout,
        keys,
        [
            (items.scene, SCENE),
            (items.console, CONSOLE),
            (items.preview, PREVIEW),
        ],
    )?;
    host.set_dock_chrome(
        Some(fret_host::session::DockChromeTheme::dark()),
        Default::default(),
    )?;
    Ok(items)
}

pub(super) fn read_document(json: &[u8]) -> Result<(Dockspace, ItemKeyMap)> {
    let text = std::str::from_utf8(json)?;
    let doc = DockDocument::from_json(text)?;
    let mut keys = ItemKeyMap::new();
    let (layout, report) =
        doc.into_layout_with_policy(&mut keys, UnknownKeyPolicy::Prune, |key| {
            panel_id(key.as_str()).is_some()
        })?;
    for key in report.pruned_keys {
        eprintln!(
            "editor: skipped unavailable workspace pane {:?}",
            key.as_str()
        );
    }
    let policy = DockPolicy {
        allow_contained_floating: true,
        allow_multiview: true,
        close: ClosePolicy::Confirm,
        ..DockPolicy::default()
    };
    Ok((Dockspace::from_layout(layout, policy)?, keys))
}

fn panel_id(key: &str) -> Option<PaneId> {
    PANES
        .iter()
        .find_map(|&(id, name, _)| (name == key).then_some(id))
}

pub(super) fn pane_title(id: PaneId, dirty: bool) -> Option<&'static str> {
    match (id, dirty) {
        (SCENE, true) => Some("Scene *"),
        (PREVIEW, true) => Some("Preview *"),
        _ => PANES
            .iter()
            .find_map(|&(pane, _, title)| (pane == id).then_some(title)),
    }
}

pub(super) fn contained_frame(surface: &SolvedSurface, item: ItemId) -> Option<&SolvedFloating> {
    let pane = surface
        .layout()
        .all_panes()
        .find(|pane| pane.item == item)?;
    surface
        .layout()
        .contained
        .iter()
        .find(|frame| frame.root == pane.root)
}

pub(super) fn presented_floating(surface: &SolvedSurface, item: ItemId) -> Option<bool> {
    surface.placement(item)?;
    Some(contained_frame(surface, item).is_some())
}

pub(super) fn shares_tab_group(surface: &SolvedSurface, first: ItemId, second: ItemId) -> bool {
    let tab_group = |item| {
        surface
            .tabs()
            .iter()
            .find(|tab| tab.item == Some(item))
            .map(|tab| tab.tabs_node)
    };
    tab_group(first).is_some_and(|group| tab_group(second) == Some(group))
}

pub(super) struct DockChrome;

impl DockChrome {
    pub(super) fn seed(_: &mut fret_data::DataStore, _: PaneId) {}
}
