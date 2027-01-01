use std::time::Duration;

use fret_tooling::oracle::{Measurements, OracleFinding, OracleStatus, OracleVerdict};

use crate::{FretTester, TestError};

impl FretTester {
    /// Checks `FRT-RT-014` after the caller has settled the preview's input and motion.
    /// Two zero-time frames must skip both layout and paint extraction.
    pub fn inspect_preview_stability(&mut self) -> Result<OracleFinding, TestError> {
        let frames = [self.pump(Duration::ZERO)?, self.pump(Duration::ZERO)?];
        let guards: Vec<_> = frames
            .iter()
            .enumerate()
            .filter(|(_, frame)| frame.stats.layout_passes != 0 || frame.repainted)
            .map(|(index, frame)| {
                format!(
                    "Frame {} ran {} layout passes and {} dirty repaints",
                    index + 1,
                    frame.stats.layout_passes,
                    usize::from(frame.repainted),
                )
            })
            .collect();
        let (verdict, message) = if guards.is_empty() {
            (
                OracleVerdict::Pass,
                "The settled preview skipped layout and paint across two frames",
            )
        } else {
            (
                OracleVerdict::Fail,
                "The settled preview performed layout or repaint at zero elapsed time",
            )
        };
        Ok(OracleFinding::new(
            "FRT-RT-014",
            verdict,
            OracleStatus::Enforced,
            message,
            Measurements::Constraints { guards },
        )
        .with_node_id(self.root()))
    }
}
