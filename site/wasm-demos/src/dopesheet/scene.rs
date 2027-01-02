use super::*;

fn camera_rig() -> Result<TimelineDoc> {
    document()
}

// Stagger the samples across lanes so neighboring keys remain individually editable.
fn dense_curves() -> Result<TimelineDoc> {
    let mut doc = TimelineDoc::new(DocId(48));
    let step = SECOND / 40;
    for lane in 0..50 {
        let mut curve = CurveTrack::default();
        let phase = lane as f64;
        for i in 0..200 {
            let tick = Tick(step * i + step * (lane * 19 % 50) / 50);
            let t = i as f64 * 0.16 + phase;
            let value = (phase - 24.5) * 0.05 + 0.08 * t.sin() + 0.04 * (t * 2.7).cos();
            let dt = step as f64 * 0.35;
            let dv = 0.035 * (t * 1.7).cos();
            curve.insert_key(CurveKey::new(
                tick,
                value,
                KeyTangent {
                    interpolation: Interpolation::CubicBezier,
                    tangent_mode: TangentMode::Free,
                    in_dt: -dt,
                    out_dt: dt,
                    in_dv: -dv,
                    out_dv: dv,
                    ..Default::default()
                },
            ))?;
        }
        let track = doc.add_track(None, TrackKind::Curve(curve))?;
        doc.set_track_properties(
            track,
            TrackProperties {
                name: format!("Channel {:02}", lane + 1),
                ..Default::default()
            },
        )?;
    }
    Ok(doc)
}

pub(super) fn session(dense: bool, canvas_px: (f32, f32)) -> Result<DopesheetSession> {
    let viewport = Viewport2D {
        canvas_px,
        dense_curve_output: dopesheet::DenseCurveOutput::Envelope,
        mode: if dense {
            GRAPH
        } else {
            ViewMode::Split {
                split_ratio: 0.5,
                y_mode: YAxisMode::Raw,
            }
        },
        time_min: Tick(-SECOND / 10).into(),
        time_spanned: SECOND as f64 * 5.2,
        ..Default::default()
    };
    let mut session = DopesheetSession::from_doc(
        if dense {
            dense_curves()?
        } else {
            camera_rig()?
        },
        viewport,
    )?;
    session.set_row_height_policy(
        RowHeightPolicy::ByKind(TrackKindHeights {
            group: 28.,
            marker: 30.,
            discrete: 26.,
            clip: 32.,
            ..TrackKindHeights::uniform(22.)
        }),
        None,
    )?;
    if !dense {
        session.set_work_range(Some(TickRange::try_new(
            Tick(SECOND / 2),
            Tick(SECOND * 4),
        )?))?;
    }
    session.set_playhead(Tick(SECOND * 5 / 4));
    session.set_loop_mode(LoopMode::Range(TickRange::try_new(
        Tick::ZERO,
        Tick(SECOND * 5),
    )?));
    session.rebuild_snapshot()?;
    Ok(session)
}
