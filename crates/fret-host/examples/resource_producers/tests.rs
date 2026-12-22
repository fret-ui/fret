use super::*;
use fret_core::ResourceStatus;
use fret_render::DrawCmd;

#[test]
fn target_replacement_preserves_layout_and_both_nodes() {
    let mut ui = Console::new().unwrap();
    let mut text = TextLayoutCache::new();
    let _ = ui.draw(&mut text);
    let revision = ui.tree.settled_layout_revision();
    for id in [TextureId(3), TextureId(4)] {
        assert!(ui.preview(id));
        let list = ui.draw(&mut text);
        assert_eq!(
            list.commands()
                .iter()
                .filter(|cmd| matches!(cmd,DrawCmd::ExternalTexture{texture,..} if *texture==id))
                .count(),
            2
        );
        assert_eq!(ui.tree.settled_layout_revision(), revision);
    }
}

#[test]
fn repeating_a_target_id_does_not_invalidate() {
    let mut ui = Console::new().unwrap();
    assert!(ui.preview(TextureId(4)));
    ui.tree.clear_dirty();
    assert!(!ui.preview(TextureId(4)));
    assert!(ui.tree.dirty_nodes().is_empty());
    assert_eq!(ui.store.flush(&mut ui.tree).bindings_patched, 0);
}

#[test]
fn stale_and_duplicate_completions_never_upload() {
    let mut ui = Console::new().unwrap();
    let old = ui.request();
    let current = ui.request();
    assert!(ui.complete(current, || Ok(TextureId(9))));
    for generation in [old, current] {
        assert!(!ui.complete(generation, || panic!("unexpected upload")));
    }
    let banner = ui.mount.named_node("banner").unwrap();
    assert_eq!(
        ui.tree.texture_resource(banner).unwrap().resolution,
        Some(TextureResolution::Ready(TextureId(9)))
    );
}

#[test]
fn error_keeps_authored_fallback_until_retry() {
    let mut ui = Console::new().unwrap();
    let node = ui.mount.named_node("banner").unwrap();
    let fill = ui
        .tree
        .texture_resource(node)
        .unwrap()
        .fallback_color
        .unwrap();
    let failed = ui.request();
    assert!(ui.complete(failed, || Err("offline".into())));
    assert_eq!(ui.tree.resource_status(node), Some(ResourceStatus::Error));
    let list = ui.draw(&mut TextLayoutCache::new());
    assert!(
        list.commands()
            .iter()
            .any(|cmd| matches!(cmd,DrawCmd::SdfQuad{fill:f,..} if *f==fill))
    );
    let retry = ui.request();
    assert_eq!(ui.tree.resource_status(node), Some(ResourceStatus::Loading));
    assert!(ui.complete(retry, || Ok(TextureId(12))));
    assert_eq!(ui.tree.resource_status(node), Some(ResourceStatus::Ready));
}

#[test]
fn one_atlas_registration_supplies_badge_and_stretch_caps() {
    use wgpu::Features;
    for (features, compressed) in [
        (Features::empty(), false),
        (Features::TEXTURE_COMPRESSION_BC, true),
        (Features::TEXTURE_COMPRESSION_ASTC, true),
    ] {
        let mut ui = Console::new().unwrap();
        let mut calls = 0;
        ui.atlas(producer::compression(features), |format, bytes| {
            calls += 1;
            assert_eq!(format != RGBA, compressed);
            assert_eq!(bytes.len(), if compressed { 512 } else { 2048 });
            Ok(TextureId(5))
        })
        .unwrap();
        assert_eq!(calls, 1);
        let list = ui.draw(&mut TextLayoutCache::new());
        let sprites: Vec<_> = list
            .commands()
            .iter()
            .filter_map(|cmd| match cmd {
                DrawCmd::Sprite {
                    texture: TextureId(5),
                    paint,
                    ..
                } => Some(paint.and_then(|id| list.texture_paint(id)?.nine_slice)),
                _ => None,
            })
            .collect();
        assert_eq!(sprites.len(), 2);
        assert!(sprites[0].is_none());
        let caps = sprites[1].unwrap();
        assert_eq!([caps.left, caps.right, caps.top, caps.bottom], [4.; 4]);
    }
}
