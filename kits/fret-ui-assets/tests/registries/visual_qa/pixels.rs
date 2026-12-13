use super::{SCALE, SIZE};
use fret_render::{Color, Rect};
use fret_test::{
    FretTester,
    golden::{Capture, GoldenRenderer},
};

pub(super) use fret_test::golden::contrast_ratio;

pub(super) fn capture(ui: &FretTester) -> Capture {
    crate::capture_gpu(ui, SIZE.map(|side| side * SCALE as u32)).unwrap()
}

pub(super) fn capture_with_renderer(gpu: &mut GoldenRenderer, ui: &FretTester) -> Capture {
    gpu.capture(ui, SIZE.map(|side| side * SCALE as u32))
        .unwrap()
}

pub(super) fn physical(rect: Rect) -> Rect {
    Rect::new(
        rect.x * SCALE,
        rect.y * SCALE,
        rect.width * SCALE,
        rect.height * SCALE,
    )
}

pub(super) fn at(image: &Capture, point: [f32; 2]) -> [u8; 4] {
    image
        .pixel_at_logical(point)
        .unwrap_or_else(|| panic!("probe outside image at {point:?}"))
}

pub(super) fn ink(image: &Capture, rect: Rect, background: [u8; 4]) -> Option<Rect> {
    image
        .image
        .ink_bounds(physical(rect), background, 2)
        .map(|bounds| {
            Rect::new(
                bounds.x / SCALE,
                bounds.y / SCALE,
                bounds.width / SCALE,
                bounds.height / SCALE,
            )
        })
}

pub(super) fn region(image: &Capture, rect: Rect) -> impl Iterator<Item = [u8; 4]> {
    let rect = physical(rect);
    let edge = |value: f32| (value - 0.5).ceil() as u32;
    (edge(rect.y)..edge(rect.y + rect.height)).flat_map(move |y| {
        (edge(rect.x)..edge(rect.x + rect.width)).map(move |x| image.image.pixel(x, y).unwrap())
    })
}

pub(super) fn region_changed(first: &Capture, second: &Capture, rect: Rect) -> bool {
    !region(first, rect).eq(region(second, rect))
}

pub(super) fn changed_pixels<'a>(
    frame: &'a Capture,
    blank: &'a Capture,
) -> impl Iterator<Item = (usize, &'a [u8; 4], &'a [u8; 4])> + 'a {
    super::changed_pixels(&frame.image, &blank.image)
}

pub(super) fn assert_same_region(first: &Capture, second: &Capture, rect: Rect) {
    assert!(rect.width >= 1.0 && rect.height >= 1.0);
    assert!(
        !region_changed(first, second, rect),
        "pixels changed in {rect:?}"
    );
}

pub(super) fn linear([red, green, blue, alpha]: [u8; 4]) -> Color {
    Color::from_srgb8(red, green, blue, alpha)
}

pub(super) fn srgb(color: Color) -> [u8; 4] {
    let encode = |linear: f32| {
        let value = if linear <= 0.003_130_8 {
            12.92 * linear
        } else {
            1.055 * linear.powf(1.0 / 2.4) - 0.055
        };
        (255.0 * value).round() as u8
    };
    [
        encode(color.r),
        encode(color.g),
        encode(color.b),
        (255.0 * color.a).round() as u8,
    ]
}

pub(super) fn assert_color(actual: [u8; 4], expected: [u8; 4]) {
    assert_eq!(actual[3], expected[3]);
    assert!(
        actual[..3]
            .iter()
            .zip(expected)
            .all(|(&a, b)| a.abs_diff(b) <= 1),
        "{actual:?} != {expected:?}"
    );
}

pub(super) fn assert_color_picker(ui: &FretTester, image: &Capture) {
    use fret_inspector::color::{ColorPicker, ColorPlane};

    let mut picker = ColorPicker::new(Color::from_linear(1.0, 0.0, 0.0, 1.0)).unwrap();
    picker.set_plane(ColorPlane::Sv);

    let plane = super::bounds(ui, "color-picker-sv");
    let hue = super::bounds(ui, "color_picker_hue_material");
    let physical_center = |point: [f32; 2]| point.map(|v| ((v * SCALE).floor() + 0.5) / SCALE);
    let point = physical_center(super::center(plane));
    let saturation = (point[0] - plane.x) / plane.width;
    let value = 1.0 - (point[1] - plane.y) / plane.height;
    picker
        .set_coordinates([0.0, saturation.into(), value.into()])
        .unwrap();
    assert_color(at(image, point), srgb(picker.linear()));
    let point = physical_center([hue.x + hue.width / 12.0, super::center(hue)[1]]);
    let degrees = (point[0] - hue.x) / hue.width * 360.0;
    picker.set_coordinates([degrees.into(), 1.0, 1.0]).unwrap();
    assert_color(at(image, point), srgb(picker.linear()));
}
