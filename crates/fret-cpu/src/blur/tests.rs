use super::*;
use fret_render::LayerBlur;

fn input(len: usize, hdr: bool) -> Vec<Pixel> {
    (0..len)
        .map(|i| {
            let a = (i % 19) as f32 / 18.0;
            [
                a * 0.75,
                a * if hdr && i % 3 == 1 { 5.0 } else { 0.3 },
                a,
                a,
            ]
        })
        .collect()
}

#[test]
fn gaussian_matches_scalar_sdr_hdr_and_alpha_only() {
    let mut scratch = LayerFilters::default();
    for (hdr, alpha) in [(false, false), (true, false), (true, true)] {
        for size in [[1, 5], [31, 27], [4, 3]] {
            let src = input(size[0] * size[1], hdr);
            for sigma in [0.01, 1.25, 4.0, 7.0, 14.0, 256.0] {
                let plan = LayerBlur::new(sigma, 1.0).unwrap();

                let mut expected = src.clone();
                let mut dims = size;
                for pass in 0..plan.reductions() + 2 {
                    let reduce = pass < plan.reductions();
                    let next = if reduce {
                        dims.map(|n| n.div_ceil(2))
                    } else {
                        dims
                    };
                    let mut out = Vec::new();
                    filter_pass(&mut out, next, |[x, y]| {
                        let mut sum = [0.0; 4];
                        let mut total = 0.0;
                        let mut tap = |point, base| {
                            let pixel = load(&expected, dims, point);
                            let w = base * if alpha { 1.0 } else { karis(pixel) };
                            total += w;
                            for c in 0..4 {
                                sum[c] += pixel[c] * w;
                            }
                        };
                        if reduce {
                            for j in 0..2 {
                                for i in 0..2 {
                                    tap([2 * x + i, 2 * y + j], 1.0);
                                }
                            }
                        } else {
                            let r = (3.0 * plan.sigma()).ceil() as isize;
                            for i in -r..=r {
                                let n = i as f32 / plan.sigma();
                                tap(
                                    if pass == plan.reductions() {
                                        [x + i, y]
                                    } else {
                                        [x, y + i]
                                    },
                                    (-0.5 * n * n).exp(),
                                );
                            }
                        }
                        sum.map(|v| v * total.recip())
                    })
                    .unwrap();
                    dims = next;
                    expected = out;
                }
                if alpha {
                    let mut mask: Vec<_> = src.iter().map(|p| p[3]).collect();
                    let actual = gaussian(&mut scratch.alpha, &mask, size, plan).unwrap();
                    assert!(
                        actual
                            .pixels
                            .iter()
                            .copied()
                            .eq(expected.iter().map(|p| p[3]))
                    );
                    actual.expand(&mut mask, size);
                    for (i, &v) in mask.iter().enumerate() {
                        let c = center(i, size);
                        let point = std::array::from_fn(|axis| {
                            (c[axis] / actual.stride).clamp(0.5, dims[axis] as f32 - 0.5)
                        });
                        assert_eq!(v, bilinear(point, |point| load(&expected, dims, point))[3]);
                    }
                    continue;
                }
                let actual = gaussian(&mut scratch.pass, &src, size, plan).unwrap();
                assert_eq!(actual.pixels, expected);
                let mut expanded = src.clone();
                actual.expand(&mut expanded, size);
                for (i, &p) in expanded.iter().enumerate() {
                    let c = center(i, size);
                    let point = std::array::from_fn(|axis| {
                        (c[axis] / actual.stride).clamp(0.5, dims[axis] as f32 - 0.5)
                    });
                    assert_eq!(p, bilinear(point, |point| load(&expected, dims, point)));
                }
            }
        }
    }
}

#[test]
fn reciprocal_is_exact_at_every_u16_transition() {
    for radius in [
        0,
        1,
        2,
        12,
        257,
        32767,
        32768,
        65535,
        1 << 24,
        u64::from(u32::MAX),
    ] {
        let k = radius * 2 + 1;
        let avg = BoxAverage::new(k);
        for code in 0..=u64::from(u16::MAX) {
            for n in [
                (code * k).saturating_sub(radius),
                code * k,
                code * k + radius,
            ] {
                assert_eq!(u64::from(avg.round(n)), (n + radius) / k);
            }
        }
    }
}

#[test]
fn backdrop_matches_clamped_scalar_box_including_partial_rows() {
    let canvas = PixelRect::new(17, 9);
    let src = input(canvas.area(), true);
    let mut blur = Blur::default();
    for out in [canvas, PixelRect::from_edges([[3, 1], [8, 6]])] {
        for r in [1i64, 3, 17] {
            let mut actual = src.clone();
            blur.apply(&mut actual, canvas, out, r as usize, |_, _, p, dst| {
                *dst = p
            });
            let mut fixed: Vec<_> = src.iter().copied().map(pixel16).collect();
            let mut direct = Blur::default();
            direct.apply_u16(&mut fixed, canvas, out, r as usize, |_, _, p, dst| *dst = p);
            assert_eq!(direct.row_quant.capacity(), 0);
            let k = (2 * r + 1) as u64;
            for y in out.y0..out.y1 {
                for x in out.x0..out.x1 {
                    let expected = std::array::from_fn(|ch| {
                        let mut sum = 0;
                        for j in y - r..=y + r {
                            let mut row = 0;
                            for i in x - r..=x + r {
                                let v = src[canvas.index(i.clamp(0, 16), j.clamp(0, 8))][ch];
                                row += (unit(v) * MAX_SAMPLE).round() as u64;
                            }
                            sum += (row + k / 2) / k;
                        }
                        assert_eq!(u64::from(fixed[canvas.index(x, y)][ch]), (sum + k / 2) / k);
                        sum as f32 * (k as f32 * MAX_SAMPLE).recip()
                    });
                    assert_eq!(actual[canvas.index(x, y)], expected);
                }
            }
        }
    }
}
