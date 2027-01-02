use super::*;

impl Frame {
    pub fn render_band(
        &self,
        scratch: &mut Scratch,
        mut band: Band<'_>,
    ) -> Result<usize, CpuRenderError> {
        let damage = &self.dirty[..self.count];
        let clip = PixelRect {
            y0: band.y0 as i64,
            y1: band.y1 as i64,
            ..self.extent
        };
        let rows = self.scene.strip_rows() as i64;
        let mut count = 0;
        for (i, &region) in damage.iter().enumerate() {
            let dirty = region.intersection(clip);
            if dirty.is_empty() {
                continue;
            }
            // Outward rounding can create a shared physical edge. All writes
            // reconstruct the same value, but stats count each center once.
            count += dirty.area();
            for (j, &prior) in damage[..i].iter().enumerate() {
                let hit = dirty.intersection(prior);
                let mut overlap = hit.area();
                for &earlier in &damage[..j] {
                    overlap -= hit.intersection(earlier).area();
                }
                count -= overlap;
            }
            let mut y0 = dirty.y0;
            while y0 < dirty.y1 {
                let mut strip = PixelRect {
                    y0,
                    y1: ((y0 / rows + 1) * rows).min(dirty.y1),
                    ..dirty
                };
                let mut bounds = if strip == region {
                    self.replay[i]
                } else {
                    self.scene.replay_region(strip, self.extent)
                };
                // Choose precision on the absolute grid. A tiny dirty rect or a
                // worker boundary can omit a halo needed elsewhere in this row.
                let fixed = self.strip_sdr(strip, bounds);
                // Fixed spatial crops and large overlapping backdrop halos can
                // otherwise reconstruct the entire viewport for every strip.
                if (self.scene.spatial() || bounds.height() >= 2 * self.scene.strip_rows())
                    && bounds.y1 > strip.y1
                    && strip.y1 < dirty.y1
                {
                    let end = self.scene.merge_end(strip, bounds).min(dirty.y1);
                    while strip.y1 < end {
                        let next = PixelRect {
                            y0: strip.y1,
                            y1: (strip.y1 + rows).min(end),
                            ..strip
                        };
                        if self.strip_sdr(next, next) != fixed {
                            break;
                        }
                        strip.y1 = next.y1;
                    }
                    bounds = self.scene.replay_region(strip, self.extent);
                }
                #[cfg(not(target_arch = "wasm32"))]
                if fixed {
                    self.flat_strip(
                        &mut scratch.sdr,
                        &mut scratch.lut16,
                        &mut scratch.blur,
                        &mut band,
                        strip,
                        bounds,
                    )?;
                } else if !self.scene.layers.is_empty() {
                    self.replay(scratch, bounds)?;
                    band.output(&scratch.canvases[0], strip);
                } else {
                    scratch.ensure_root()?;
                    self.flat_strip(
                        &mut scratch.canvases[0],
                        &mut scratch.lut,
                        &mut scratch.blur,
                        &mut band,
                        strip,
                        bounds,
                    )?;
                }
                #[cfg(target_arch = "wasm32")]
                {
                    let _ = fixed;
                    if !self.scene.layers.is_empty() {
                        self.replay(scratch, bounds)?;
                        band.output(&scratch.canvases[0], strip);
                    } else {
                        scratch.ensure_root()?;
                        self.flat_strip(
                            &mut scratch.canvases[0],
                            &mut scratch.lut,
                            &mut scratch.blur,
                            &mut band,
                            strip,
                            bounds,
                        )?;
                    }
                }
                y0 = strip.y1;
            }
        }
        Ok(count)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn strip_sdr(&self, strip: PixelRect, bounds: PixelRect) -> bool {
        if !self.scene.sdr(bounds) {
            return false;
        }
        if !self.scene.has_backdrops() {
            return true;
        }
        let rows = self.scene.strip_rows() as i64;
        let y0 = strip.y0 / rows * rows;
        let full = PixelRect {
            y0,
            y1: (y0 + rows).min(self.extent.y1),
            ..self.extent
        };
        self.scene.sdr(self.scene.replay_region(full, self.extent))
    }

    #[cfg(target_arch = "wasm32")]
    fn strip_sdr(&self, _strip: PixelRect, _bounds: PixelRect) -> bool {
        false
    }

    fn spans(&self, draw: &Draw) -> Option<Spans> {
        let Paint::Quad(id) = draw.paint else {
            return None;
        };
        self.scene.quad_spans(id)
    }

    fn flat_strip<P: Storage>(
        &self,
        canvas: &mut Canvas<P>,
        lut: &mut GlyphLut<P>,
        blur: &mut Blur,
        band: &mut Band<'_>,
        strip: PixelRect,
        bounds: PixelRect,
    ) -> Result<(), CpuRenderError> {
        let mut draws = self.scene.draws(bounds).peekable();
        let mut base = Solid::new(self.clear, span::Dither::Off);
        if let Some(Spans::SolidAxisRect { rect, fill }) =
            draws.peek().and_then(|draw| self.spans(draw))
            && fill.color[3] == 1.0
            && rect.intersection(bounds) == bounds
        {
            base = fill;
            draws.next();
        }
        if strip == bounds && draws.peek().is_none() && base.amp == [0.0; 3] {
            band.uniform(strip, P::convert(base.color).encoded(band.format));
            return Ok(());
        }
        canvas.rect = bounds;
        let area = bounds.checked_canvas_area()?;
        reserve_vec(&mut canvas.pixels, area)?;
        canvas.pixels.resize(area, P::default());
        if base.color[3] == 1.0 && !self.scene.has_backdrops() && !self.scene.has_materials() {
            self.background(canvas, base, draws.clone());
        } else if base.amp == [0.0; 3] {
            canvas.pixels.fill(P::convert(base.color));
        } else {
            for y in bounds.y0..bounds.y1 {
                canvas.fill(y, bounds.x0, bounds.x1, base);
            }
        }
        for draw in draws {
            // When no later blur reads this output, filter only the rows
            // being presented. Input still includes the complete halo.
            let independent_blur = self.scene.independent_blurs
                && match draw.paint {
                    Paint::BackdropBlur { .. } => true,
                    Paint::CustomMaterial(id) => self.scene.materials[id].blur_radius != 0,
                    _ => false,
                };
            if independent_blur {
                let clipped = Draw {
                    bounds: draw.bounds.intersection(strip),
                    ..*draw
                };
                self.draw(&clipped, canvas, blur, lut, true);
            } else {
                self.draw(draw, canvas, blur, lut, true);
            }
        }
        band.output(canvas, strip);
        Ok(())
    }

    // No destination reads across pixels before the opaque overwrites. Keep
    // only proven interiors. Extra occluders cost overdraw, never correctness.
    fn background<'a, P: Storage>(
        &self,
        canvas: &mut Canvas<P>,
        base: Solid,
        draws: impl Iterator<Item = &'a Draw>,
    ) {
        let bounds = canvas.rect;
        let mut candidates = [PixelRect::default(); 16];
        let mut n = 0;
        for draw in draws {
            let rect = match self.spans(draw) {
                Some(Spans::SolidAxisRect { rect, fill }) if fill.color[3] == 1.0 => rect,
                Some(Spans::RoundedSolidCard {
                    body, core, fill, ..
                }) if fill.color[3] == 1.0 => PixelRect {
                    x0: core.x0,
                    x1: core.x1,
                    ..body
                },
                _ => continue,
            }
            .intersection(bounds);
            if !rect.is_empty() {
                candidates[n] = rect;
                n += 1;
                if n == candidates.len() {
                    break;
                }
            }
        }
        if n == 0 && base.amp == [0.0; 3] {
            canvas.pixels.fill(P::convert(base.color));
            return;
        }
        let spans = &mut candidates[..n];
        for i in 1..spans.len() {
            let mut j = i;
            while j > 0 && spans[j - 1].x0 > spans[j].x0 {
                spans.swap(j - 1, j);
                j -= 1;
            }
        }
        for y in bounds.y0..bounds.y1 {
            let mut left = bounds.x0;
            for r in spans.iter() {
                if (r.y0..r.y1).contains(&y) {
                    canvas.fill(y, left, r.x0, base);
                    left = left.max(r.x1);
                }
            }
            canvas.fill(y, left, bounds.x1, base);
        }
    }
}
