use fret_core::NodeId;
use fret_core::behaviors::{
    FloatingEngine, GeometryInput, PlacedLayer, PlacementPipeline, PlacementStep, PlacementTarget,
};
use fret_render::{Homography2d, Rect};

use PlacementStep::Shift;

mod attachments;
mod projection;
mod robustness;

const VIEWPORT: Rect = Rect::new(0.0, 0.0, 200.0, 160.0);

const COUNTEREXAMPLE: Homography2d =
    Homography2d([[0.0, 1.0, -0.005], [-1.0, 0.0, 0.0], [100.0, 0.0, 1.0]]);

const RECEDING_Y: Homography2d =
    Homography2d([[1.0, 0.0, 0.0], [0.0, 1.0, 1.0 / 16.0], [0.0, 0.0, 1.0]]);

fn pipeline(steps: &[PlacementStep]) -> PlacementPipeline {
    PlacementPipeline::try_from_steps(steps).unwrap()
}

fn virtual_input(reference: Rect, viewport: Rect, size: [f32; 2]) -> GeometryInput {
    GeometryInput::new(
        NodeId::default(),
        PlacementTarget::Rect(reference),
        viewport,
        size,
    )
}

fn point_input(point: [f32; 2], viewport: Rect, size: [f32; 2]) -> GeometryInput {
    GeometryInput::new(
        NodeId::default(),
        PlacementTarget::Point(point),
        viewport,
        size,
    )
}

fn place(input: GeometryInput, pipeline: &PlacementPipeline) -> PlacedLayer {
    FloatingEngine::finish(
        &FloatingEngine::resolve(input, pipeline),
        input.natural_local(),
    )
    .placed()
    .unwrap()
}

fn close(actual: f32, expected: f32) {
    assert!((actual - expected).abs() < 0.002, "{actual} != {expected}");
}

fn corners(rect: Rect) -> [[f32; 2]; 4] {
    let (x, y, right, bottom) = (rect.x, rect.y, rect.x + rect.width, rect.y + rect.height);
    [[x, y], [right, y], [right, bottom], [x, bottom]]
}

fn inside(rect: Rect, viewport: Rect) -> bool {
    corners(rect)
        .into_iter()
        .all(|[x, y]| viewport.contains(x, y))
}

fn shift(along_edge: bool, normal_to_edge: bool) -> PlacementStep {
    Shift {
        padding: 0.0,
        along_edge,
        normal_to_edge,
        limit_to_anchor: false,
    }
}

fn assert_finite(placed: PlacedLayer) {
    for rect in [
        placed.bounds,
        placed.local_bounds(),
        placed.surface_bounds(),
    ] {
        assert!(
            [rect.x, rect.y, rect.width, rect.height]
                .into_iter()
                .all(f32::is_finite)
        );
    }
    assert!(
        placed
            .anchor_point
            .into_iter()
            .chain(placed.available_size)
            .all(f32::is_finite)
    );
    assert!(
        placed
            .transform_origin()
            .into_iter()
            .all(|value| (0.0..=1.0).contains(&value))
    );
    assert!(placed.arrow.is_none_or(|arrow| arrow.offset().is_finite()));
}
