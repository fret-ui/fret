use super::*;

// Collapse the interval index to one band and disable its budget. Then solve
// every edge at every texel, including quadratics, without any AABB pruning.
fn check_reference(path: &OutlinePath, spread: u32) {
    let mut fast = Rasterizer::default();
    let mut image = RasterImage::new();
    fast.render(path, Transform::IDENTITY, spread, 512, &mut image)
        .unwrap();
    let mut reference = Rasterizer::default();
    reference.build_edges(path, Transform::IDENTITY).unwrap();
    reference.index.bands[0].extend(0..reference.raw_edges.len() as u16);
    reference
        .resolve_and_color(&mut PrepBudget {
            remaining: usize::MAX,
            ..PrepBudget::new()
        })
        .unwrap();
    assert_eq!(fast.edges.len(), reference.edges.len());
    let RasterPlacement {
        left,
        top,
        width,
        height,
    } = image.placement;
    let radius = f64::from(spread) + 2.0;
    let mut values = Vec::new();
    let mut crossings = Vec::new();
    for row in 0..height {
        let y = f64::from(top) - f64::from(row) - 0.5;
        crossings.clear();
        for edge in &reference.raw_edges {
            edge.crossings(y, &mut crossings);
        }
        for column in 0..width {
            let x = f64::from(left) + f64::from(column) + 0.5;
            let winding: i32 = crossings
                .iter()
                .filter(|(cx, _)| *cx <= x)
                .map(|(_, d)| d)
                .sum();
            let far = if winding == 0 { -radius } else { radius };
            let mut closest = [Distance::FAR; 3];
            let mut alpha = radius * radius;
            for edge in &reference.edges {
                let d = edge.nearest(Point { x, y });
                alpha = alpha.min(d.squared);
                for (channel, best) in CHANNELS.into_iter().zip(&mut closest) {
                    if edge.color & channel != 0 && d.squared <= radius * radius {
                        best.take_closer(d);
                    }
                }
            }
            let [r, g, b] = closest.map(|d| {
                if d.squared.is_infinite() {
                    far
                } else {
                    d.pseudo_signed()
                }
            });
            values.push([r, g, b, alpha.sqrt().copysign(far)]);
        }
    }
    error_correction(
        &mut values,
        &mut Vec::new(),
        width as usize,
        height as usize,
    );
    for (i, (&expected, actual)) in values.iter().zip(&fast.samples).enumerate() {
        assert_eq!(
            actual.map(f64::to_bits),
            expected.map(f64::to_bits),
            "sample {i} at width {width}"
        );
        let rgba = expected.map(|v| (128.0 + v * (127.0 / f64::from(spread))).round() as u8);
        assert_eq!(image.data[4 * i..4 * i + 4], rgba, "pixel {i}");
    }
}

fn stroke_grid(ppem: u32, seed: u32) -> OutlinePath {
    let mut path = OutlinePath::default();
    let unit = ppem as f32 / 100.0;
    for row in 0..10 {
        for col in 0..6 {
            let k = (row * 13 + col * 7 + seed) % 17;
            let x = (col as f32 * 16.0 + (k % 3) as f32) * unit - 2.25;
            let y = (row as f32 * 10.0 + (k % 2) as f32) * unit - 5.75;
            let (w, h) = if k.is_multiple_of(4) {
                (3.0, 8.0)
            } else {
                (9.0 + (k % 5) as f32, 2.0 + (k % 3) as f32)
            };
            let (w, h) = (w * unit, h * unit);
            path.move_to(x, y);
            path.line_to(x + w, y);
            if k.is_multiple_of(3) {
                path.quad_to(x + w + unit, y + h * 0.5, x + w, y + h);
            } else {
                path.line_to(x + w, y + h);
            }
            path.line_to(x, y + h + unit * (seed % 11) as f32 / 12.0);
            path.close();
        }
    }
    path
}

#[test]
fn grid_and_y_index_match_all_edge_reference() {
    let mut path = OutlinePath::default();
    contour(
        &mut path,
        &[(-3.0, -1.5), (60.25, 0.0), (64.0, 52.0), (0.0, 54.25)],
    );
    check_reference(&path, 6);
    contour(
        &mut path,
        &[(10.0, 15.0), (75.0, 15.0), (75.0, 25.0), (10.0, 25.0)],
    );
    check_reference(&path, 16);
    let mut bow = OutlinePath::default();
    contour(
        &mut bow,
        &[(0.0, 0.0), (32.5, 32.5), (0.0, 32.5), (32.5, 0.0)],
    );
    check_reference(&bow, 6);
    for ppem in [64, 144] {
        check_reference(&stroke_grid(ppem, 2), 6);
    }
}

#[test]
fn complex_strokes_survive_both_work_budgets() {
    let mut rasterizer = Rasterizer::default();
    let mut image = RasterImage::new();
    for ppem in [64, 144] {
        for seed in 0..50 {
            let path = stroke_grid(ppem, seed);
            assert_eq!(
                rasterizer.render(&path, Transform::IDENTITY, SPREAD, 512, &mut image),
                Ok(()),
                "{ppem} ppem, seed {seed}"
            );
            assert!(rasterizer.edges.len() >= 240);
            assert!(
                image
                    .data
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .any(|pixel| pixel[0] != pixel[1])
            );
        }
    }
}

#[test]
fn empty_cell_respects_raw_sliver_crossings() {
    let mut path = OutlinePath::default();
    contour(&mut path, &[(0., 0.), (10., 0.), (10., 10.), (0., 10.)]);
    // Put a sample center inside the sliver, away from either end cap.
    contour(
        &mut path,
        &[
            (36.4996, -20.),
            (36.5004, -20.),
            (36.5004, 30.),
            (36.4996, 30.),
        ],
    );
    let mut r = Rasterizer::default();
    let mut image = RasterImage::new();
    r.render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
        .unwrap();
    let x = (36 - image.placement.left) as usize;
    let y = (image.placement.top - 6) as usize;
    assert!(r.grid.cell(x, y).is_empty());
    let i = y * image.placement.width as usize + x;
    assert_eq!(r.samples[i], [8.0; 4]);
    assert_eq!(r.samples[i + 1], [-8.0; 4]);
    check_reference(&path, SPREAD);
}

#[test]
fn full_height_stems_visit_each_pair_once_without_rebuilding_scratch() {
    let edges: Vec<_> = (0..MAX_SEGMENTS)
        .map(|i| {
            let x = i as f64;
            Edge::new(Curve::Line(Point { x, y: 0.0 }, Point { x, y: 512.0 })).unwrap()
        })
        .collect();
    let mut index = YIndex::default();
    index.build(&edges);
    let capacity = |index: &YIndex| {
        index
            .bands
            .iter()
            .chain(&index.starts)
            .map(Vec::capacity)
            .sum::<usize>()
    };
    let warm = capacity(&index);
    for _ in 0..3 {
        index.build(&edges);
        assert_eq!(capacity(&index), warm);
        assert_eq!(index.starts[0].len(), edges.len());
        assert!(index.starts[1..].iter().all(Vec::is_empty));
        for i in 0..edges.len() {
            assert!(index.later_overlaps(&edges, i).eq(i + 1..edges.len()));
        }
    }
}

#[test]
fn warmed_raster_reuses_all_scratch_storage() {
    let path = stroke_grid(144, 1);
    let curved = overlapping_lenses();
    let mut r = Rasterizer::default();
    let mut image = RasterImage::new();
    r.render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
        .unwrap();
    r.render(&curved, Transform::IDENTITY, SPREAD, 512, &mut image)
        .unwrap();
    assert!(r.splits.iter().any(|v| !v.is_empty()));
    assert!(!r.visible.is_empty() && !r.used.is_empty() && r.quad_stack.capacity() > 0);
    let capacities = |r: &Rasterizer, image: &RasterImage| {
        [
            r.edges.capacity(),
            r.raw_edges.capacity(),
            r.contours.capacity(),
            r.contour_flips.capacity(),
            r.membership.capacity(),
            r.splits.capacity(),
            r.splits.iter().map(Vec::capacity).sum(),
            r.visible.capacity(),
            r.used.capacity(),
            r.quad_stack.capacity(),
            r.crossings.capacity(),
            r.samples.capacity(),
            r.fix_mask.capacity(),
            r.index.bands.iter().map(Vec::capacity).sum(),
            r.index.starts.iter().map(Vec::capacity).sum(),
            r.grid.cell_offsets.capacity(),
            r.grid.cell_edges.capacity(),
            image.data.capacity(),
        ]
    };
    let warm = capacities(&r, &image);
    for _ in 0..4 {
        r.render(&path, Transform::IDENTITY, SPREAD, 512, &mut image)
            .unwrap();
        r.render(&curved, Transform::IDENTITY, SPREAD, 512, &mut image)
            .unwrap();
        assert_eq!(capacities(&r, &image), warm);
    }
}
