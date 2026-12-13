#[test]
fn repeat_polygon_tessellation_reuses_ear_clipping_storage() {
    use fret_canvas::{CanvasCmd, Painter2D};

    let mut painter = Painter2D::new();
    painter.push(CanvasCmd::Polygon {
        points: vec![
            [0.0, 0.0],
            [20.0, 0.0],
            [20.0, 20.0],
            [8.0, 8.0],
            [0.0, 20.0],
        ],
        fill_color: fret_render::Color::WHITE,
        stroke: None,
    });
    let mut triangles = Vec::new();
    painter.tessellate(0.25, &mut triangles);
    assert_eq!(triangles.len(), 3);
    let expected = triangles.clone();
    let allocations = allocation_counter::measure(|| {
        for _ in 0..100 {
            triangles.clear();
            painter.tessellate(0.25, &mut triangles);
            assert_eq!(triangles, expected);
        }
    });
    assert_eq!(allocations.count_total, 0);
}
