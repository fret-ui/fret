pub mod asset_dependencies;

pub fn register(registry: &mut super::panels::PanelRegistry) -> super::Result<()> {
    registry.register_plugin(asset_dependencies::registration())
}
