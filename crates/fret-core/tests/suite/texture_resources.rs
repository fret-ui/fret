use fret_core::{ResourceStatus, TextureResolution, TextureResource};
use fret_render::{Color, TextureId};

#[test]
fn resource_resolution_and_fallback_are_independent() {
    let direct = Some(TextureId(1));
    let fallback = TextureId(2);
    let ready = TextureId(3);
    let mut resource = TextureResource::default().with(|resource| {
        resource.resolution = None;
        resource.fallback_texture = Some(fallback);
        resource.fallback_color = Some(Color::WHITE);
    });
    assert_eq!(resource.status(), None);
    assert_eq!(resource.effective_texture(direct), direct);

    resource.resolution = Some(TextureResolution::Loading);
    assert_eq!(resource.status(), Some(ResourceStatus::Loading));
    assert_eq!(resource.effective_texture(direct), Some(fallback));
    assert_eq!(resource.fallback_color(direct), None);

    resource.resolution = Some(TextureResolution::Ready(ready));
    assert_eq!(resource.status(), Some(ResourceStatus::Ready));
    assert_eq!(resource.effective_texture(direct), Some(ready));

    resource.resolution = Some(TextureResolution::Error);
    assert_eq!(resource.status(), Some(ResourceStatus::Error));
    assert_eq!(resource.effective_texture(direct), Some(fallback));
    resource.fallback_texture = Some(TextureId(0));
    assert_eq!(resource.effective_texture(direct), None);
    assert_eq!(resource.fallback_color(direct), Some(Color::WHITE));

    resource.resolution = Some(TextureResolution::Ready(TextureId(0)));
    assert_eq!(resource.status(), Some(ResourceStatus::Error));
    assert_eq!(resource.fallback_color(direct), Some(Color::WHITE));
}
