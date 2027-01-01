//! Estimate timer oversleep without polling between frames.

use std::time::Duration;

const MIN: Duration = Duration::from_micros(50);
const MAX: Duration = Duration::from_millis(1);

pub(super) struct WaitPacer {
    lead: Duration,
}

impl Default for WaitPacer {
    fn default() -> Self {
        Self { lead: MIN }
    }
}

impl WaitPacer {
    pub(super) fn wait_for(&self, timeout: Duration) -> Duration {
        // An on-time wake leaves at most MAX, even if observe just shrank the
        // lead. Wait out that tail without deducting the new lead again.
        if timeout > MAX {
            timeout - self.lead
        } else {
            timeout
        }
    }

    pub(super) fn observe(&mut self, requested: Duration, elapsed: Duration) {
        let Some(late) = elapsed.checked_sub(requested) else {
            return;
        };
        let rate = if late > self.lead { 0.25 } else { 0.05 };
        self.lead = (self.lead.mul_f64(1.0 - rate) + late.mul_f64(rate)).clamp(MIN, MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn learns_oversleep_quickly_and_recovers_slowly() {
        let mut pacer = WaitPacer::default();
        let frame = Duration::from_millis(16);
        pacer.observe(frame, frame + Duration::from_micros(850));
        assert_eq!(pacer.wait_for(frame), frame - Duration::from_micros(250));
        pacer.observe(frame, frame);
        assert_eq!(pacer.lead, Duration::from_nanos(237_500));
        pacer.observe(frame, Duration::ZERO);
        assert_eq!(pacer.lead, Duration::from_nanos(237_500));
    }

    #[test]
    fn exact_timer_reaches_each_deadline_in_at_most_two_waits() {
        let mut pacer = WaitPacer { lead: MAX };
        let frame = Duration::from_millis(16);
        for _ in 0..64 {
            let mut remaining = frame;
            for _ in 0..2 {
                let wait = pacer.wait_for(remaining);
                pacer.observe(wait, wait);
                remaining -= wait;
                if remaining.is_zero() {
                    break;
                }
            }
            assert_eq!(remaining, Duration::ZERO);
        }
    }

    #[test]
    fn bounded_lead_preserves_due_and_short_waits() {
        let mut pacer = WaitPacer::default();
        pacer.observe(MAX, MAX);
        assert_eq!(pacer.lead, MIN);
        pacer.observe(MAX, Duration::from_secs(1));
        assert_eq!(pacer.lead, MAX);
        for tail in [Duration::ZERO, MIN, MAX] {
            assert_eq!(pacer.wait_for(tail), tail);
        }
    }
}
